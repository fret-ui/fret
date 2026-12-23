#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_core::{ImeQuery, SurfaceMapping};
use fret_core::{InputResponse, Utf16Range};
use fret_platform_windows::{PhysicalRect, Win32ImeEvent, WindowsIme, defer_ime_locks};

use super::{ChangeSource, ImeWindowEvent, InputEvent, Instant, NodeId, SurfaceId, ime_input};
use super::{HostedSurface, ImeCache, ImeSessionStamp, ImeTarget, NativeWindow};
use crate::session::input::dispatch_surface_input_at;
use winit::event::Ime;

#[derive(Clone, Copy)]
pub(super) struct TsfDocument {
    // Tracks the committed publication plus changes Fret has accepted from this store.
    stamp: ImeSessionStamp,
    preedit: Option<TsfPreedit>,
    committed_utf16_len: usize,
}

#[derive(Clone, Copy)]
struct TsfPreedit {
    range: Utf16Range,
    selection_before: [usize; 2],
}

#[derive(Clone, Copy)]
enum TsfEdit {
    Preedit(Option<Utf16Range>),
    Commit,
    Replace(Utf16Range, [usize; 2]),
    Select([usize; 2]),
    Cancel,
}

#[derive(Clone, Copy)]
pub(in crate::session) struct WindowsImeInput {
    document: TsfDocument,
    edit: TsfEdit,
    phase: Option<ImeWindowEvent>,
}

impl WindowsImeInput {
    pub(in crate::session) fn has_input_event(&self) -> bool {
        // Selection has no public InputEvent. Use the empty preedit internally to
        // take the same layout and document admission path.
        !matches!(self.edit, TsfEdit::Select(_))
    }
}

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
trait WindowsImeSeam {
    fn supports_surrounding_text(&self) -> bool;
    fn enable(&mut self, area: Option<PhysicalRect>) -> bool;
    fn disable(&mut self) -> bool;
    fn set_cursor_area(&mut self, area: Option<PhysicalRect>) -> bool;
    fn set_surrounding(&mut self, draft: &str, selection_utf16: [usize; 2]) -> bool;
    fn pop_event(&mut self) -> Option<Win32ImeEvent>;
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
impl WindowsImeSeam for WindowsIme {
    fn supports_surrounding_text(&self) -> bool {
        self.uses_tsf()
    }

    fn enable(&mut self, area: Option<PhysicalRect>) -> bool {
        self.enable(area)
    }

    fn disable(&mut self) -> bool {
        self.disable()
    }

    fn set_cursor_area(&mut self, area: Option<PhysicalRect>) -> bool {
        self.set_cursor_area(area)
    }

    fn set_surrounding(&mut self, draft: &str, selection_utf16: [usize; 2]) -> bool {
        self.set_surrounding(draft, selection_utf16)
    }

    fn pop_event(&mut self) -> Option<Win32ImeEvent> {
        self.pop_event()
    }
}

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
fn candidate_area(
    query: ImeQuery,
    mapping: SurfaceMapping,
    pane: Option<fret_dockspace::PanePlacement>,
) -> Option<PhysicalRect> {
    if query.clipped {
        return None;
    }
    let mut rect = query.ime_anchor_rect();
    let mut clip = mapping.physical_content_rect();
    if let Some(pane) = pane {
        rect = rect.translated([pane.layout_bounds.x, pane.layout_bounds.y]);
        clip = clip.intersection(mapping.physical_rect(pane.clip))?;
    }
    let rect = mapping.physical_rect(rect);
    let left = rect.x.max(clip.x);
    let top = rect.y.max(clip.y);
    let right = (rect.x + rect.width.max(1.0)).min(clip.x + clip.width);
    let bottom = (rect.y + rect.height.max(1.0)).min(clip.y + clip.height);
    if ![left, top, right, bottom].into_iter().all(f32::is_finite) || left >= right || top >= bottom
    {
        return None;
    }
    Some(PhysicalRect {
        left: left.floor() as i32,
        top: top.floor() as i32,
        right: right.ceil() as i32,
        bottom: bottom.ceil() as i32,
    })
}

fn draft_and_selection(ui: &HostedSurface, node: NodeId) -> Option<(&str, [usize; 2])> {
    let edit = ui.tree.text_edit(node)?;
    let selection = edit.selection();
    let caret = edit.caret();
    let anchor = if caret == selection.start {
        selection.end
    } else {
        selection.start
    };
    Some((
        edit.draft(),
        [edit.utf16_at_byte(anchor)?, edit.utf16_at_byte(caret)?],
    ))
}

impl TsfDocument {
    fn valid_range(self, range: Utf16Range) -> bool {
        range.start <= range.end && range.end <= self.committed_utf16_len
    }

    fn accept_replacement(
        &mut self,
        ui: &HostedSurface,
        range: Utf16Range,
        text: &str,
        selection: [usize; 2],
    ) -> bool {
        let node = self.stamp.occupant.node;
        let new_end = range.start + text.encode_utf16().count();
        let len = self.committed_utf16_len - range.end + new_end;
        if ui
            .tree
            .text_for_range_utf16(node, Utf16Range::new(range.start, new_end))
            != Some(text)
            || !ui
                .tree
                .text_edit(node)
                .is_some_and(|edit| edit.utf16_at_byte(edit.draft().len()) == Some(len))
            || draft_and_selection(ui, node).is_none_or(|(_, actual)| actual != selection)
        {
            return false;
        }
        self.committed_utf16_len = len;
        self.preedit = None;
        true
    }

    fn clear_preedit(&mut self, ui: &mut HostedSurface) -> bool {
        let Some(preedit) = self.preedit.take() else {
            return true;
        };
        let node = self.stamp.occupant.node;
        let _ = ui.tree.discard_text_preedit(ui.root, node);
        draft_and_selection(ui, node)
            .is_some_and(|(_, selection)| selection == preedit.selection_before)
            || ui
                .tree
                .set_text_selection_utf16(node, preedit.selection_before)
    }

    fn prepare_preedit(
        &mut self,
        ui: &mut HostedSurface,
        replacement: Option<Utf16Range>,
        has_text: bool,
    ) -> bool {
        let node = self.stamp.occupant.node;
        if replacement.is_some_and(|range| !self.valid_range(range)) {
            return false;
        }
        if let Some(preedit) = self.preedit
            && replacement.is_some_and(|range| range != preedit.range)
            && !self.clear_preedit(ui)
        {
            return false;
        }
        let Some((_, selection)) = draft_and_selection(ui, node) else {
            return false;
        };
        let selected = Utf16Range::new(
            selection[0].min(selection[1]),
            selection[0].max(selection[1]),
        );
        let preedit = self.preedit.get_or_insert(TsfPreedit {
            range: replacement.unwrap_or(selected),
            selection_before: selection,
        });
        !has_text
            || ui.tree.text_commit_is_ime(node)
            || selected == preedit.range
            || ui
                .tree
                .set_text_selection_utf16(node, [preedit.range.start, preedit.range.end])
    }

    fn replace_range(
        &mut self,
        ui: &mut HostedSurface,
        range: Utf16Range,
        text: &str,
        selection: [usize; 2],
    ) -> bool {
        let node = self.stamp.occupant.node;
        if !self.valid_range(range) {
            return false;
        }
        let marked = self
            .preedit
            .filter(|preedit| preedit.range == range)
            .and_then(|_| ui.tree.marked_range_utf16(node));
        if marked.is_none() && !self.clear_preedit(ui) {
            return false;
        }
        if !ui.tree.replace_text_in_range_utf16(
            ui.root,
            node,
            marked.unwrap_or(range),
            text,
            ChangeSource::Keyboard,
        ) {
            return false;
        }
        // Core can limit or normalize the replacement. Its resulting caret is
        // still valid if the requested selection cannot be applied to that draft.
        let _ = ui.tree.set_text_selection_utf16(node, selection);
        true
    }
}

impl ImeCache {
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    fn settle_windows_target(
        &mut self,
        (surface, ui): (SurfaceId, &HostedSurface),
        area: Option<PhysicalRect>,
        platform: &mut impl WindowsImeSeam,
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
            self.occupant = ui.tree.occupant_id(target.node);
        }
        if platform.supports_surrounding_text() {
            let Some(stamp) = self.editor_stamp(surface, ui) else {
                return false;
            };
            // Publication can supersede a native snapshot during this redraw.
            // Late callbacks still describe the old store, so detach it before rebinding.
            if let Some(document) = self.tsf_document
                && document.stamp != stamp
            {
                if document.preedit.is_some() {
                    return false;
                }
                while let Some(event) = platform.pop_event() {
                    if !matches!(event, Win32ImeEvent::RequestLayout) {
                        return false;
                    }
                }
            }
            if self
                .tsf_document
                .is_none_or(|document| document.stamp != stamp)
            {
                let Some((draft, selection)) = draft_and_selection(ui, target.node)
                    .filter(|_| !ui.tree.text_commit_is_ime(target.node))
                else {
                    return false;
                };
                if platform.set_surrounding(draft, selection) {
                    self.tsf_document = platform.supports_surrounding_text().then(|| TsfDocument {
                        stamp,
                        preedit: None,
                        committed_utf16_len: draft.encode_utf16().count(),
                    });
                } else if platform.supports_surrounding_text() {
                    return false;
                }
            }
        }
        let needs_enable = self.handoff.reenable_pending() || !self.handoff.is_enabled();
        if needs_enable {
            // The first TSF lock can be requested during AssociateFocus.
            let enabled = platform.enable(area);
            if !platform.supports_surrounding_text() {
                self.tsf_document = None;
            }
            if !enabled {
                self.enable_retry_at = Some(Instant::now() + super::PLATFORM_RETRY_DELAY);
                return true;
            }
            self.enable_retry_at = None;
            self.handoff.enabled_for(self.target);
            self.windows_area = Some(area);
        }
        if self.windows_area != Some(area) && platform.set_cursor_area(area) {
            self.windows_area = Some(area);
        }
        true
    }

    fn admit_tsf_input(
        &mut self,
        stamp: ImeSessionStamp,
        event: Win32ImeEvent,
    ) -> Option<(InputEvent, WindowsImeInput)> {
        use ImeWindowEvent as Phase;
        let document = self
            .tsf_document
            .filter(|document| document.stamp == stamp)?;
        let (event, edit, phase) = match event {
            Win32ImeEvent::Preedit {
                text,
                selection_utf8,
                replacement_utf16,
            } => {
                let phase = Phase::preedit(&text);
                (
                    ime_input(Ime::Preedit(text, selection_utf8))?,
                    TsfEdit::Preedit(
                        replacement_utf16.map(|range| Utf16Range::new(range.start, range.end)),
                    ),
                    Some(phase),
                )
            }
            Win32ImeEvent::Commit(text) => (
                InputEvent::TextCommit(text.into()),
                TsfEdit::Commit,
                Some(Phase::Commit),
            ),
            Win32ImeEvent::ReplaceRange {
                range,
                text,
                selection,
            } => (
                InputEvent::TextCommit(text.into()),
                TsfEdit::Replace(Utf16Range::new(range.start, range.end), selection),
                Some(Phase::Commit),
            ),
            Win32ImeEvent::SetSelection(selection) => {
                (empty_preedit(), TsfEdit::Select(selection), None)
            }
            Win32ImeEvent::Cancel => (empty_preedit(), TsfEdit::Cancel, Some(Phase::EmptyPreedit)),
            _ => return None,
        };
        if !self.accepts_phase(phase.unwrap_or(Phase::Commit)) {
            return None;
        }
        // Reestablish the stamp only when the retained editor accepts this packet.
        // A preflush or interceptor can change the document before that happens.
        self.tsf_document = None;
        Some((
            event,
            WindowsImeInput {
                document,
                edit,
                phase,
            },
        ))
    }

    fn apply_tsf_input(
        &mut self,
        ui: &mut HostedSurface,
        input: &WindowsImeInput,
        event: &InputEvent,
        now: Instant,
    ) -> InputResponse {
        let WindowsImeInput {
            mut document,
            edit,
            phase,
        } = *input;
        let stamp = document.stamp;
        let node = stamp.occupant.node;
        let Some(target) = self
            .target
            .filter(|_| self.stamp(stamp.surface, ui) == Some(stamp))
        else {
            return InputResponse::default().with(|response| response.suppressed = true);
        };
        let marked = ui.tree.text_commit_is_ime(node);
        let revision = ui.tree.text_edit(node).map(|edit| edit.content_revision());
        let dispatch = |ui: &mut HostedSurface| {
            dispatch_surface_input_at(
                ui,
                event,
                fret_core::InputOrigin::Real,
                None,
                (None, None),
                now,
                |_| None,
            )
        };
        let direct = |consumed| {
            InputResponse::default().with(|response| {
                response.consumed = consumed;
                response.target = Some(node);
            })
        };
        let mut expected_epoch = Some(target.epoch);
        let (response, replacement) = match (edit, event) {
            (TsfEdit::Preedit(range), InputEvent::ImePreedit { text, .. }) => {
                if !document.prepare_preedit(ui, range, !text.is_empty()) {
                    return direct(false);
                }
                expected_epoch = ui.tree.text_ime_epoch(node);
                let mut response = dispatch(ui);
                // Clearing an already empty mark is also a valid TSF update.
                response.consumed |= text.is_empty();
                (response, None)
            }
            (TsfEdit::Commit, InputEvent::TextCommit(text)) => {
                let Some(preedit) = document.preedit else {
                    return direct(false);
                };
                if text.is_empty() || !ui.tree.text_commit_is_ime(node) {
                    return direct(false);
                }
                // Core settles a nonempty commit by resetting its commit state
                // and clearing the dispatched stamp. The IME epoch stays live.
                let caret = preedit.range.start + text.encode_utf16().count();
                (
                    dispatch(ui),
                    Some((preedit.range, text.as_str(), [caret; 2])),
                )
            }
            (TsfEdit::Replace(range, selection), InputEvent::TextCommit(text)) => {
                let response = direct(document.replace_range(ui, range, text, selection));
                expected_epoch = ui.tree.text_ime_epoch(node);
                (response, Some((range, text.as_str(), selection)))
            }
            (TsfEdit::Select(selection), _) => (
                direct(ui.tree.set_text_selection_utf16(node, selection)),
                None,
            ),
            (TsfEdit::Cancel, _) => {
                let response = direct(document.clear_preedit(ui));
                expected_epoch = ui.tree.text_ime_epoch(node);
                (response, None)
            }
            _ => return direct(false),
        };
        if response.suppressed || !response.consumed {
            return response;
        }
        if let Some(current) = ImeTarget::current(stamp.surface, ui).filter(|current| {
            Some(current.epoch) == expected_epoch
                && ImeTarget {
                    epoch: target.epoch,
                    ..*current
                } == target
        }) {
            // Discarding a mark may advance Core's IME epoch while TSF stays attached.
            self.target = Some(current);
            self.handoff.refresh_owner(self.target);
            let agrees = replacement.is_none_or(|(range, text, selection)| {
                document.accept_replacement(ui, range, text, selection)
            });
            if agrees && let Some(stamp) = self.stamp(stamp.surface, ui) {
                document.stamp = stamp;
                self.tsf_document = Some(document);
                if let Some(phase) = phase {
                    self.escape
                        .observe_phase(current, phase, marked, now, false);
                }
            }
        }
        if matches!(edit, TsfEdit::Replace(..)) {
            ui.notify_text_change(node, revision, ChangeSource::Keyboard);
        }
        response
    }
}

fn empty_preedit() -> InputEvent {
    InputEvent::ImePreedit {
        text: Default::default(),
        selection_utf16: None,
    }
}

impl NativeWindow {
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn settle_windows_ime(
        &mut self,
        ui: Option<&mut HostedSurface>,
        text: &mut fret_core::text::TextLayoutCache,
    ) {
        let Some((surface, ui)) = self.active.zip(ui).filter(|_| !self.retiring) else {
            return;
        };
        let area = if !self.occluded && ui.tree.has_settled_surface_layout(ui.root) {
            ui.tree
                .ime_query(ui.root, text)
                .and_then(|query| candidate_area(query, self.input_mapping(), self.pane_placement))
        } else {
            None
        };
        let _busy = defer_ime_locks();
        if let Some(platform) = &mut self.windows_ime
            && !self
                .ime
                .settle_windows_target((surface, ui), area, platform)
        {
            self.retire_ime_session(Some(ui));
        }
    }

    pub(super) fn invalidate_pending_windows_layout(
        &mut self,
        active: Option<(SurfaceId, &HostedSurface)>,
    ) {
        if self.uses_tsf_ime()
            && self.ime.windows_area.flatten().is_some()
            && active.is_none_or(|(surface, ui)| {
                !ui.tree.has_settled_surface_layout(ui.root)
                    || self
                        .ime
                        .tsf_document
                        .is_some_and(|doc| self.ime.stamp(surface, ui) != Some(doc.stamp))
            })
        {
            self.invalidate_ime_area();
        }
    }

    pub(in crate::session) fn notify_windows_ime_moved(&mut self) {
        if let Some(area) = self.ime.windows_area.flatten()
            && let Some(platform) = self
                .windows_ime
                .as_mut()
                .filter(|platform| platform.uses_tsf())
        {
            let _busy = defer_ime_locks();
            platform.set_cursor_area(Some(area));
        }
    }

    pub(in crate::session) fn uses_tsf_ime(&self) -> bool {
        self.windows_ime.as_ref().is_some_and(WindowsIme::uses_tsf)
    }

    pub(in crate::session) fn has_windows_ime(&self) -> bool {
        self.windows_ime.is_some()
    }

    pub(in crate::session) fn flush_windows_ime_locks(&mut self) {
        if let Some(platform) = &mut self.windows_ime {
            platform.flush_async_locks();
        }
    }

    pub(in crate::session) fn pop_windows_ime(&mut self) -> Option<Win32ImeEvent> {
        self.windows_ime.as_mut()?.pop_event()
    }

    pub(in crate::session) fn windows_ime_event(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        event: Win32ImeEvent,
    ) -> Option<(InputEvent, ImeSessionStamp, WindowsImeInput)> {
        self.validate_ime_session(Some(ui));
        let stamp = self.ime.stamp(surface, ui)?;
        if matches!(event, Win32ImeEvent::RequestLayout) {
            self.ime.windows_area = None;
            self.request_redraw();
            return None;
        }
        if self
            .ime
            .tsf_document
            .is_none_or(|document| document.stamp != stamp)
        {
            self.retire_ime_session(Some(ui));
            return None;
        }
        match event {
            Win32ImeEvent::Enabled => {
                if self.ime.accepts_phase(ImeWindowEvent::Enabled) {
                    ui.tree.resume_text_ime(ui.root, stamp.occupant.node);
                }
                None
            }
            _ => self
                .ime
                .admit_tsf_input(stamp, event)
                .map(|(event, edit)| (event, stamp, edit)),
        }
    }

    pub(in crate::session) fn apply_windows_ime_input(
        &mut self,
        ui: &mut HostedSurface,
        input: &WindowsImeInput,
        event: &InputEvent,
        now: Instant,
    ) -> InputResponse {
        let response = self.ime.apply_tsf_input(ui, input, event, now);
        self.invalidate_ime_area();
        self.request_redraw();
        response
    }

    pub(in crate::session) fn finish_windows_ime_input(
        &mut self,
        stamp: ImeSessionStamp,
        ui: &mut HostedSurface,
    ) {
        if self.ime.tsf_document.is_none() && self.ime.ime_session_epoch == stamp.ime_session_epoch
        {
            self.retire_ime_session(Some(ui));
        }
    }

    #[cfg(all(test, feature = "backend-cpu"))]
    pub(in crate::session) fn use_synthetic_winit_ime(&mut self) {
        self.windows_ime = None;
        self.fake_winit_ime = true;
    }
}

#[cfg(test)]
mod tests;
