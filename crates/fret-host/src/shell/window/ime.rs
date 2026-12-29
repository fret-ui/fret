use std::ops::Range;
use std::time::{Duration, Instant};

use fret_core::{
    ChangeSource, ImePurpose, InputEvent, KeyCode, NodeId, OccupantId, SeatId, TreeId, Utf16Range,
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
use crate::SurfaceId;
#[cfg(any(
    test,
    all(
        not(target_os = "windows"),
        any(feature = "backend-cpu", feature = "backend-wgpu")
    )
))]
use crate::{HostSessionDriver, PlatformEffect};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(in crate::session) use macos::AppKitInput;
#[cfg(any(test, target_os = "windows", target_os = "macos"))]
mod desktop;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) use desktop::ImeSegment;
#[cfg(target_os = "windows")]
pub(in crate::session) use desktop::windows_clauses;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub(in crate::session) use windows::WindowsImeInput;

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
    node: NodeId,
    identity: u64,
    focus_revision: u64,
    epoch: u64,
    custom: bool,
    attachment: Option<TextTargetStamp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionDocRevision {
    Core(DocRevision),
    Custom(u64, Option<fret_core::TextInputStamp>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::session) struct ImeSessionStamp {
    surface: SurfaceId,
    occupant: OccupantId,
    ime_session_epoch: u64,
    doc_revision: SessionDocRevision,
}

#[derive(Debug)]
pub(in crate::session) struct NativePreedit {
    occupant: OccupantId,
    revision: DocRevision,
    epoch: u64,
    clauses: Vec<fret_core::text::PreeditClause>,
}

impl HostedSurface {
    /// Native clause decorations relative to the current UiTree marked range.
    /// Custom text targets receive their clauses directly in SetMarkedText.
    pub fn native_preedit_clauses(&self, node: NodeId) -> &[fret_core::text::PreeditClause] {
        let Some(mark) = &self.native_preedit else {
            return &[];
        };
        if mark.occupant.node == node
            && mark.occupant.is_live_in(&self.tree)
            && self.tree.text_ime_epoch(node) == Some(mark.epoch)
            && self
                .tree
                .text_edit(node)
                .is_some_and(|e| e.doc_revision() == mark.revision)
            && self.tree.marked_range_utf16(node).is_some()
            && ImeTarget::current(SurfaceId::ROOT, self)
                .is_some_and(|t| t.node == node && !t.custom)
        {
            &mark.clauses
        } else {
            &[]
        }
    }
    pub(in crate::session) fn record_native_preedit(
        &mut self,
        stamp: ImeSessionStamp,
        clauses: &[fret_core::text::PreeditClause],
    ) {
        self.native_preedit = None;
        let node = stamp.occupant.node;
        if !clauses.is_empty()
            && let Some(range) = self.tree.marked_range_utf16(node)
            && clauses
                .iter()
                .all(|c| c.range().end <= range.end - range.start)
            && let Some(edit) = self.tree.text_edit(node)
            && let Some(epoch) = self.tree.text_ime_epoch(node)
        {
            self.native_preedit = Some(NativePreedit {
                occupant: stamp.occupant,
                revision: edit.doc_revision(),
                epoch,
                clauses: clauses.to_vec(),
            });
        }
    }
}

impl ImeSessionStamp {
    fn same_document(self, other: Self) -> bool {
        match (self.doc_revision, other.doc_revision) {
            (SessionDocRevision::Core(_), SessionDocRevision::Core(_))
            | (SessionDocRevision::Custom(_, None), SessionDocRevision::Custom(_, None)) => true,
            (SessionDocRevision::Custom(_, Some(a)), SessionDocRevision::Custom(_, Some(b))) => {
                a.target == b.target && a.content.doc_id == b.content.doc_id
            }
            _ => false,
        }
    }
    pub(in crate::session) fn typed(self) -> bool {
        matches!(self.doc_revision, SessionDocRevision::Custom(_, Some(_)))
    }
    #[cfg(any(
        target_os = "macos",
        all(
            target_os = "windows",
            any(test, feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    fn token(self) -> [u64; 4] {
        let revision = match self.doc_revision {
            SessionDocRevision::Core(r) => r.0,
            SessionDocRevision::Custom(r, _) => r,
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
    let snapshot = ui.custom_ime()?;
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
    selection: Range<usize>,
    caret: usize,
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
    fn new(stamp: ImeSessionStamp, ui: &HostedSurface) -> Option<Self> {
        let node = stamp.occupant.node;
        // The core editor owns the marked range through its commit or cancellation.
        if ui.tree.text_commit_is_ime(node) {
            return None;
        }
        if let Some(edit) = ui.tree.text_edit(node) {
            let draft = edit.draft();
            let selection = edit.selection();
            let spare =
                super::window_seam::IME_SURROUNDING_MAX_BYTES.checked_sub(selection.len())?;
            let start = draft.ceil_char_boundary(selection.start.saturating_sub(spare / 2));
            let end = draft.floor_char_boundary(selection.end.saturating_add(spare - spare / 2));
            return Some(Self {
                stamp,
                excerpt: start..end,
                selection,
                caret: edit.caret(),
            });
        }
        let custom = ui.custom_ime().filter(|s| s.node() == node)?;
        if custom.is_composing() {
            return None;
        }
        let draft = custom.surrounding_text();
        let a = custom.surrounding_anchor_utf8().min(draft.len());
        let c = custom.surrounding_cursor_utf8().min(draft.len());
        let selection = a.min(c)..a.max(c);
        let spare = super::window_seam::IME_SURROUNDING_MAX_BYTES.checked_sub(selection.len())?;
        let start = draft.ceil_char_boundary(selection.start.saturating_sub(spare / 2));
        let end = draft.floor_char_boundary(selection.end.saturating_add(spare - spare / 2));
        Some(Self {
            stamp,
            excerpt: start..end,
            selection,
            caret: c,
        })
    }

    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    fn update(&self, ui: &HostedSurface) -> Option<ImeUpdate> {
        let draft = ui
            .tree
            .text_edit(self.stamp.occupant.node)
            .map(|edit| edit.draft())
            .or_else(|| {
                ui.custom_ime()
                    .filter(|s| s.node() == self.stamp.occupant.node)
                    .map(|s| s.surrounding_text())
            })?;
        let anchor = if self.caret == self.selection.start {
            self.selection.end
        } else {
            self.selection.start
        };
        Some(ImeUpdate::Surrounding {
            text: draft.get(self.excerpt.clone())?.to_owned(),
            cursor: self.caret - self.excerpt.start,
            anchor: anchor - self.excerpt.start,
        })
    }

    fn contains_delete(&self, before: usize, after: usize) -> bool {
        (before != 0 || after != 0)
            && self
                .selection
                .start
                .checked_sub(before)
                .is_some_and(|start| start >= self.excerpt.start)
            && self
                .selection
                .end
                .checked_add(after)
                .is_some_and(|end| end <= self.excerpt.end)
    }

    fn delete(&self, ui: &mut HostedSurface, before: usize, after: usize) -> Option<()> {
        let start = self.selection.start.checked_sub(before)?;
        let end = self.selection.end.checked_add(after)?;
        if !self.contains_delete(before, after) {
            return None;
        }
        let node = self.stamp.occupant.node;
        let edit = ui.tree.text_edit(node)?;
        let revision = edit.content_revision();
        let draft = edit.draft();
        let start_utf16 = edit.utf16_at_byte(start)?;
        let end_utf16 = edit.utf16_at_byte(end)?;
        let selected = draft.get(self.selection.clone())?.to_owned();
        let selection_end = start_utf16 + selected.encode_utf16().count();
        let selection = if self.caret == self.selection.start {
            [selection_end, start_utf16]
        } else {
            [start_utf16, selection_end]
        };
        if !ui.tree.replace_text_in_range_utf16(
            ui.root,
            node,
            Utf16Range::new(start_utf16, end_utf16),
            &selected,
            ChangeSource::Keyboard,
        ) {
            return None;
        }
        if !selected.is_empty() {
            let _ = ui.tree.set_text_selection_utf16(node, selection);
        }
        ui.notify_text_change(node, Some(revision), ChangeSource::Keyboard);
        Some(())
    }
}

// Native transactions own document credentials. Layout is independently published.
fn edit_stamp(mut stamp: fret_core::TextInputStamp) -> fret_core::TextInputStamp {
    stamp.geometry = Default::default();
    stamp
}

impl ImeTarget {
    fn revision(self, ui: &HostedSurface) -> Option<SessionDocRevision> {
        Some(if self.custom {
            SessionDocRevision::Custom(
                ui.custom_ime()
                    .filter(|s| s.node() == self.node)?
                    .doc_revision(),
                ui.custom_ime()?.stamp.map(edit_stamp),
            )
        } else {
            SessionDocRevision::Core(ui.tree.text_edit(self.node)?.doc_revision())
        })
    }

    fn current(surface: SurfaceId, ui: &HostedSurface) -> Option<Self> {
        let tree = &ui.tree;
        let node = tree.focused()?;
        if !tree.window_has_focus(ui.root)
            || !tree
                .text_capabilities(ui.root, SeatId::PRIMARY, node)
                .can_edit_public()
        {
            return None;
        }
        if tree.is_text_editing(node) {
            if tree
                .text_edit(node)?
                .config()
                .is_some_and(|config| config.ime_purpose == ImePurpose::Password)
            {
                return None;
            }
            return Some(Self {
                surface,
                tree: tree.id(),
                node,
                identity: tree.semantics_id(node),
                focus_revision: tree.focus_revision_for_seat(SeatId::PRIMARY),
                epoch: tree.text_ime_epoch(node)?,
                custom: false,
                attachment: None,
            });
        }
        let custom = ui.custom_ime().filter(|s| s.node() == node)?;
        let attachment = custom.stamp.map(|s| s.target);
        if attachment.is_some_and(|t| t.seat != tree.seat_stamp(SeatId::PRIMARY)) {
            return None;
        }
        Some(Self {
            surface,
            tree: tree.id(),
            node,
            identity: tree.semantics_id(node),
            focus_revision: tree.focus_revision_for_seat(SeatId::PRIMARY),
            epoch: custom.ime_epoch(),
            custom: true,
            attachment,
        })
    }
}

#[derive(Default)]
struct ImeEscape {
    ending: Option<(ImeTarget, Instant)>,
    held: bool,
}

impl ImeEscape {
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
        match phase {
            _ if native_consumes_key => self.ending = None,
            Disabled | Preedit => self.ending = None,
            EmptyPreedit | Commit if marked => self.ending = Some((target, now + Self::HANDOFF)),
            _ => {}
        }
    }

    fn consume(
        &mut self,
        target: Option<ImeTarget>,
        event: &InputEvent,
        pending_commit: bool,
        now: Instant,
    ) -> bool {
        match event {
            InputEvent::KeyUp { stroke } if stroke.key == KeyCode::Escape => {
                std::mem::take(&mut self.held)
            }
            InputEvent::KeyDown { stroke, repeat } => {
                let ending = self.ending.take();
                if stroke.key != KeyCode::Escape || stroke.modifiers.shortcut() {
                    return false;
                }
                if *repeat {
                    return self.held;
                }
                self.held = ending.is_some_and(|(owner, deadline)| {
                    target == Some(owner) && (pending_commit || now < deadline)
                });
                self.held
            }
            _ => false,
        }
    }
}

#[derive(Default)]
pub(super) struct ImeCache {
    handoff: ImeHandoffSession<Option<ImeTarget>>,
    #[cfg(target_os = "linux")]
    linux: fret_platform_linux::LinuxImeAdapter<ImeSessionStamp>,
    #[cfg(target_os = "macos")]
    appkit: Option<macos::Publication>,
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
    tsf_document: Option<windows::TsfDocument>,
    #[cfg(target_os = "windows")]
    imm_document: Option<ImeSessionStamp>,
    surrounding: Option<SurroundingSnapshot>,
    escape: ImeEscape,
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
        let snapshot = self
            .stamp(surface, ui)
            .and_then(|stamp| SurroundingSnapshot::new(stamp, ui));
        if snapshot == self.surrounding {
            return;
        }
        let update = snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.update(ui))
            .unwrap_or(ImeUpdate::Surrounding {
                text: String::new(),
                cursor: 0,
                anchor: 0,
            });
        self.surrounding = send(update).then_some(snapshot).flatten();
    }

    fn delete_surrounding(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        before: usize,
        after: usize,
    ) -> bool {
        let Some(snapshot) = &self.surrounding else {
            return false;
        };
        if !self.handoff.is_active()
            || self.stamp(surface, ui) != Some(snapshot.stamp)
            || ui.tree.text_commit_is_ime(snapshot.stamp.occupant.node)
            || snapshot.delete(ui, before, after).is_none()
        {
            return false;
        }
        self.surrounding = None;
        true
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
        let doc_revision = target.revision(ui)?;
        (occupant.node == target.node
            && occupant.tree == target.tree
            && occupant.is_live_in(&ui.tree)
            && ImeTarget::current(surface, ui) == Some(target))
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
        self.linux.retire();
        #[cfg(target_os = "macos")]
        {
            self.appkit = None;
        }
        #[cfg(target_os = "windows")]
        {
            self.windows_stamp = None;
        }
        if self.target.take().is_some() {
            self.ime_session_epoch += 1;
        }
        self.occupant = None;
        self.enable_retry_at = None;
        self.escape.ending = None;
        self.invalidate_cursor_area();
        self.surrounding = None;
        #[cfg(target_os = "windows")]
        {
            self.tsf_document = None;
            self.imm_document = None;
        }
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
            self.occupant = active.and_then(|(_, ui)| ui.tree.occupant_id(self.target?.node));
            if platform.supports_surrounding_text()
                && let Some((surface, ui)) = active
            {
                self.publish_surrounding(surface, ui, |update| platform.ime_update(update));
            }
        }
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
            if target.custom {
                if ui.custom_ime().is_some_and(|s| {
                    s.node() == target.node
                        && s.ime_epoch() == target.epoch
                        && s.stamp.map(|s| s.target) == target.attachment
                }) {
                    ui.request_custom_ime_discard(target.node);
                }
            } else if ui.tree.text_ime_epoch(target.node) == Some(target.epoch) {
                let _ = ui.tree.discard_text_preedit(ui.root, target.node);
            }
        }
    }

    fn disable_editor(&mut self, target: ImeTarget, ui: &mut HostedSurface, os: &str) {
        if target.custom {
            if ui.custom_ime().is_some_and(|s| s.is_composing()) {
                ui.request_custom_ime_discard(target.node);
            }
        } else {
            let _ = ui.tree.discard_text_preedit(ui.root, target.node);
        }
        if native_ime_consumes_terminating_key(os, &Ime::Disabled) {
            ui.tree.finish_ime_key_sequence(ui.root);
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
        let target = self
            .escape
            .ending
            .and_then(|_| ImeTarget::current(surface, ui));
        let pending_commit = target.is_some_and(|target| {
            if target.custom {
                ui.custom_ime()
                    .is_some_and(|s| s.node() == target.node && s.is_composing())
            } else {
                ui.tree.text_commit_is_ime(target.node)
            }
        });
        if !self.escape.consume(target, event, pending_commit, now) {
            return false;
        }
        if matches!(event, InputEvent::KeyDown { repeat: false, .. }) {
            if let Some(target) = target {
                if target.custom {
                    ui.request_custom_ime_discard(target.node);
                } else {
                    let _ = ui.tree.discard_text_preedit(ui.root, target.node);
                }
            }
            ui.tree.finish_ime_key_sequence(ui.root);
        }
        true
    }
}

fn verify_custom_delete_receipt(
    snapshot: &crate::CustomImeSnapshot,
    expected: fret_core::TextInputStamp,
    next: fret_core::TextInputStamp,
    before: usize,
    after: usize,
) -> bool {
    let text = snapshot.surrounding_text();
    let anchor = snapshot.surrounding_anchor_utf8();
    let cursor = snapshot.surrounding_cursor_utf8();
    let low = anchor.min(cursor);
    let high = anchor.max(cursor);
    let Some(start) = low.checked_sub(before) else {
        return false;
    };
    let Some(end) = high.checked_add(after) else {
        return false;
    };
    let Some(selected) = text.get(low..high) else {
        return false;
    };
    let Some(start_text) = text.get(..start) else {
        return false;
    };
    let Some(end_text) = text.get(..end) else {
        return false;
    };
    let replaced = fret_core::Utf16Range::new(
        start_text.encode_utf16().count(),
        end_text.encode_utf16().count(),
    );
    let selection_start = start_text.encode_utf16().count();
    let selected_len = selected.encode_utf16().count();
    let post = if cursor == low {
        [selection_start + selected_len, selection_start]
    } else {
        [selection_start, selection_start + selected_len]
    };
    let receipt = snapshot.last_receipt.as_ref();
    snapshot.expects_receipt
        && next.target == expected.target
        && next.content.doc_id == expected.content.doc_id
        && next.content.doc_rev != expected.content.doc_rev
        && receipt.is_some_and(|r| {
            r.source_stamp() == expected
                && r.result_revision() == next.content.doc_rev
                && r.primary_replaced_utf16() == replaced
                && r.inserted_text() == selected
                && r.post_primary_selection_utf16() == post
                && !r.linked_mirrors()
        })
}

impl NativeWindow {
    pub(in crate::session) fn delete_ime_surrounding(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut fret_core::text::TextLayoutCache,
        before: usize,
        after: usize,
    ) -> bool {
        self.validate_ime_session(Some(ui));
        #[cfg(target_os = "linux")]
        if !self.linux_delete(surface, ui, app, text, before, after) {
            return false;
        }
        #[cfg(target_os = "linux")]
        let owner = self.ime.stamp(surface, ui);
        let changed = if let Some(snapshot) = self.ime.surrounding.as_ref()
            && let SessionDocRevision::Custom(_, Some(expected)) = snapshot.stamp.doc_revision
        {
            if !self.ime.handoff.is_active()
                || self.ime.stamp(surface, ui) != Some(snapshot.stamp)
                || !snapshot.contains_delete(before, after)
            {
                return false;
            }
            use fret_core::text::TextInputRequest;
            let node = snapshot.stamp.occupant.node;
            let request = TextInputRequest::DeleteSurrounding {
                expected_target: expected.target,
                expected_content: expected.content,
                expected_composition: expected.composition,
                before_bytes: before,
                after_bytes: after,
            };
            self.ime.surrounding = None;
            if !app.custom_text_input(surface, ui, node, request) {
                return false;
            }
            app.sync_custom_ime(surface, ui, text);
            ui.custom_ime()
                .and_then(|snapshot| {
                    let next = snapshot.input_stamp()?;
                    Some(verify_custom_delete_receipt(
                        snapshot, expected, next, before, after,
                    ))
                })
                .unwrap_or(false)
        } else {
            self.ime.delete_surrounding(surface, ui, before, after)
        };
        if changed {
            #[cfg(target_os = "linux")]
            if let Some(owner) = owner {
                self.accept_linux_revision(owner, ui);
            }
            self.request_redraw();
        }
        changed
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
        #[cfg(target_os = "windows")]
        let _ime_busy = fret_platform_windows::defer_ime_locks();
        let active = self.active.zip(ui).filter(|_| !self.retiring);
        #[cfg(target_os = "windows")]
        self.invalidate_pending_windows_layout(
            active.as_ref().map(|(surface, ui)| (*surface, &**ui)),
        );
        #[cfg(target_os = "windows")]
        let platform = &mut self.windows_ime;
        #[cfg(target_os = "windows")]
        let disable = |_| {
            platform
                .as_mut()
                .is_none_or(fret_platform_windows::WindowsIme::disable)
        };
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
            let _busy = fret_platform_windows::defer_ime_locks();
            let platform = &mut self.windows_ime;
            self.ime.retire(|_| {
                platform
                    .as_mut()
                    .is_none_or(fret_platform_windows::WindowsIme::disable)
            });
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

    pub(in crate::session) fn retire_native_receipt(
        &mut self,
        stamp: ImeSessionStamp,
        ui: &mut HostedSurface,
    ) {
        if self.ime.ime_session_epoch == stamp.ime_session_epoch
            && self.ime.occupant == Some(stamp.occupant)
        {
            self.invalidate_ime_session();
            self.request_redraw();
        } else {
            self.validate_ime_session(Some(ui));
        }
    }

    pub(in crate::session) fn reject_native_edit(&mut self, ui: &mut HostedSurface) {
        // Rejection must never request IMM32 completion of a dependent edit.
        self.ime.discard_retired_preedit(ui);
        self.invalidate_ime_session();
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
        self.request_redraw();
    }

    pub(in crate::session) fn retire_ime_session(&mut self, ui: Option<&mut HostedSurface>) {
        if let Some(ui) = ui {
            #[cfg(target_os = "windows")]
            self.complete_imm32(ui);
            self.ime.discard_retired_preedit(ui);
        }
        self.invalidate_ime_session();
    }

    pub(in crate::session) fn finish_ime_event_batch(&mut self) {
        #[cfg(target_os = "linux")]
        self.ime.linux.finish_batch();
        #[cfg(target_os = "windows")]
        if self.ime.handoff.replacement_blocked() {
            while self.pop_windows_ime().is_some() {}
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

    pub(in crate::session) fn clear_ime_escape_handoff(&mut self) {
        self.ime.escape.ending = None;
    }

    pub(in crate::session) fn ime_owns_key(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        event: &InputEvent,
    ) -> bool {
        self.validate_ime_session(Some(ui));
        let owned = self.ime.owns_key(surface, ui, event, Instant::now());
        if owned {
            self.validate_ime_session(Some(ui));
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
        let marked = if target.custom {
            ui.custom_ime()
                .is_some_and(|s| s.node() == target.node && s.is_composing())
        } else {
            ui.tree.marked_range_utf16(target.node).is_some()
        };
        self.ime
            .escape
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
                if !target.custom {
                    ui.tree.resume_text_ime(ui.root, target.node);
                }
                self.invalidate_ime_area();
                self.request_redraw();
                None
            }
            Ime::Disabled => {
                self.ime.disable_editor(target, ui, std::env::consts::OS);
                #[cfg(target_os = "linux")]
                self.accept_linux_revision(stamp, ui);
                self.request_redraw();
                None
            }
            _ => ime_input(event).map(|event| (event, stamp)),
        }
    }

    pub(in crate::session) fn invalidate_ime_area(&mut self) -> bool {
        let changed = self.ime.invalidate_cursor_area();
        #[cfg(target_os = "windows")]
        if let Some(platform) = self.windows_ime.as_mut() {
            let _busy = fret_platform_windows::defer_ime_locks();
            if platform.set_cursor_area(None) {
                self.ime.windows_area = Some(None);
            }
        }
        changed
    }
}

#[cfg(test)]
mod ime_session_tests {
    mod recycle;

    use fret_core::{FocusMode, NodeKind, NodeStyle, UiTree, text::TextLayoutCache};

    use super::super::window_seam::tests::FakeWindow;
    use super::*;
    use crate::session::input::surface_input;

    const SURFACE: SurfaceId = SurfaceId::ROOT;

    mod linked {
        use super::*;
        use crate::TextSurfaceHostBridge;
        use crate::session::HostApp;
        use fret_editor::{
            CompletionItem, CompletionSession, EditorView, SelectionRange, SelectionSet,
        };
        pub(in crate::session::window::ime) struct LinkedApp(
            pub(in crate::session::window::ime) EditorView,
            TextSurfaceHostBridge,
        );
        impl crate::session::HostApp for LinkedApp {
            fn custom_text_input(
                &mut self,
                _: SurfaceId,
                _: &mut HostedSurface,
                _: NodeId,
                req: fret_core::text::TextInputRequest,
            ) -> bool {
                if self.1.apply_input(&mut self.0, req).is_err() {
                    return false;
                }
                if let Some(Ok(fret_editor::TransactionOutcome::Proposed(p))) =
                    self.0.last_commit_result()
                {
                    let decision = fret_editor::HostSettlementDecision::Applied {
                        canonical: p.changes().clone(),
                        revision: p.base_revision() + 1,
                    };
                    return self
                        .0
                        .settle_host_proposal(p.proposal_id(), decision)
                        .is_ok();
                }
                true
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
            let mut app = LinkedApp(v, bridge);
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
        ui.tree.resume_text_ime(ui.root, stamp.occupant.node);
        stamp
    }

    #[test]
    fn native_clause_runs_are_scoped_to_the_focused_mark() {
        use fret_core::text::{PreeditClause, PreeditClauseStyle, TextDecorationStyle};
        let (mut ui, mut text, [editor, other]) = editors();
        let mut cache = ImeCache::default();
        settle(&mut cache, &ui, &mut text);
        let stamp = enable(&mut cache, &mut ui);
        let preedit = ime_input(Ime::Preedit("文😀".into(), None)).unwrap();
        assert!(surface_input(&mut ui, &preedit, |_| None).consumed);
        let runs = [PreeditClause::new(
            Utf16Range::new(1, 3),
            PreeditClauseStyle::TargetSelected,
            TextDecorationStyle::Solid,
        )];
        ui.record_native_preedit(stamp, &runs);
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

    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_delete_receipt_rejects_selection_rewrite_before_same_batch_commit() {
        use fret_core::text::TextContentStamp;
        use fret_platform_linux::{LinuxImeAdapter, LinuxImeCapabilities, LinuxImeEvent};

        let (ui, _, _, _) = super::ime_session_tests::linked_editor(0);
        let source = ui.custom_ime().unwrap().input_stamp().unwrap();
        let mut next = source;
        next.content = TextContentStamp {
            doc_id: source.content.doc_id,
            doc_rev: source.content.doc_rev + 1,
            window_origin_byte: source.content.window_origin_byte,
            window_rev: source.content.window_rev,
        };
        let mut snapshot = ui
            .custom_ime()
            .unwrap()
            .clone()
            .with_surrounding("abcd", 1, 2);
        snapshot.stamp = Some(next);
        snapshot.expects_receipt = true;
        snapshot.last_receipt = Some(fret_core::text::TextInputCommitReceipt::new(
            source,
            next.content.doc_rev,
            fret_core::Utf16Range::new(0, 2),
            "b".into(),
            [0, 0],
            0,
            false,
        ));
        assert!(!verify_custom_delete_receipt(&snapshot, source, next, 1, 0,));

        let mut adapter = LinuxImeAdapter::default();
        adapter.enable(1, LinuxImeCapabilities::negotiate(true, false));
        adapter.publish(1, "abcd".into(), [1, 2]);
        assert!(
            adapter
                .handle(
                    1,
                    LinuxImeEvent::DeleteSurrounding {
                        before_bytes: 1,
                        after_bytes: 0,
                    },
                )
                .is_some()
        );
        adapter.reject_delete();
        assert!(
            adapter
                .handle(1, LinuxImeEvent::Commit("X".into()))
                .is_none()
        );
    }

    #[test]
    fn surrounding_delete_keeps_the_editor_ready_for_the_same_batch_commit() {
        let (mut ui, mut text, [node, _]) = editors_with_text("a🐱");
        let mut cache = ImeCache::default();
        settle(&mut cache, &ui, &mut text);
        enable(&mut cache, &mut ui);
        assert!(cache.delete_surrounding(SURFACE, &mut ui, 4, 0));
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
        assert!(!cache.delete_surrounding(SURFACE, &mut ui, 4, 3));
        enable(&mut cache, &mut ui);
        assert!(!cache.delete_surrounding(SURFACE, &mut ui, 1, 3));
        assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "a🐱é中z");
        assert!(cache.delete_surrounding(SURFACE, &mut ui, 4, 3));
        let edit = ui.tree.text_edit(editor).unwrap();
        assert_eq!(edit.draft(), "aéz");
        assert_eq!(edit.selection(), 1..3);
        assert_eq!(edit.caret(), 1);
        assert!(!cache.delete_surrounding(SURFACE, &mut ui, 1, 1));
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
        assert!(!cache.delete_surrounding(SURFACE, &mut ui, 2, 0));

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
        assert!(!cache.delete_surrounding(SURFACE, &mut ui, 0, label.len() - 2));

        assert!(ui.tree.set_text_selection_utf16(editor, [2, 2]));
        assert!(!cache.delete_surrounding(SURFACE, &mut ui, 2, 0));
        cache.publish_surrounding(SURFACE, &ui, |_| true);
        let marked = Ime::Preedit("か".into(), None);
        assert!(cache.admit_event(SURFACE, &ui, &marked).is_some());
        surface_input(&mut ui, &ime_input(marked).unwrap(), |_| None);
        assert!(!cache.delete_surrounding(SURFACE, &mut ui, 2, 0));
        assert!(ui.tree.marked_range_utf16(editor).is_some());

        assert!(ui.tree.set_focus_in(ui.root, next));
        assert!(!cache.delete_surrounding(SURFACE, &mut ui, 2, 0));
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
        use crate::session::CustomImeSnapshot;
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
        ui.set_custom_ime(Some(
            CustomImeSnapshot::new(slot, 1, 1, anchor).with_surrounding("let x = 1;", 4, 4),
        ));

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
        // Simulate active composition moving candidate rect.
        let comp_rect = Rect::new(24.0, 42.0, 48.0, 18.0);
        ui.set_custom_ime(Some(
            CustomImeSnapshot::new(slot, 1, 1, anchor)
                .with_composition(true, Some(comp_rect))
                .with_surrounding("let nihao x = 1;", 4, 9),
        ));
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
        assert_eq!(ui.take_custom_ime_discard(), Some(slot));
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
