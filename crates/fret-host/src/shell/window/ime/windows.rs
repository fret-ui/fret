#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_core::{ImeQuery, SurfaceMapping};
use fret_core::{InputResponse, Utf16Range};
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_platform_windows::PhysicalRect;
use fret_platform_windows::{Win32ImeEvent, WindowsIme, defer_ime_locks};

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
    consumed_key: bool,
}

impl WindowsImeInput {
    pub(in crate::session) fn has_input_event(&self) -> bool {
        // Selection has no public InputEvent. Use the empty preedit internally to
        // take the same layout and document admission path.
        !matches!(self.edit, TsfEdit::Select(_))
    }
}

trait Imm32Completion {
    fn complete_imm32(&mut self);
    fn pop_event(&mut self) -> Option<Win32ImeEvent>;
}

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
trait WindowsImeSeam: Imm32Completion {
    fn supports_surrounding_text(&self) -> bool;
    fn enable(&mut self, area: Option<PhysicalRect>) -> bool;
    fn disable(&mut self) -> bool;
    fn set_cursor_area(&mut self, area: Option<PhysicalRect>) -> bool;
    fn set_surrounding(&mut self, draft: &str, selection_utf16: [usize; 2]) -> bool;
}

impl Imm32Completion for WindowsIme {
    fn complete_imm32(&mut self) {
        self.complete_imm32();
    }

    fn pop_event(&mut self) -> Option<Win32ImeEvent> {
        self.pop_event()
    }
}

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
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
        self.set_grapheme_validator(fret_core::text::TextEditState::valid_grapheme_selection_utf16);
        self.set_surrounding(draft, selection_utf16)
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

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
fn measure_query(
    ui: &HostedSurface,
    node: NodeId,
    text: &mut fret_core::text::TextLayoutCache,
    mapping: SurfaceMapping,
    pane: Option<fret_dockspace::PanePlacement>,
    query: fret_platform_windows::store::LayoutQuery,
) -> Option<fret_platform_windows::store::Measurement> {
    use fret_platform_windows::store::{LayoutQuery, Measurement};
    let offset = pane.map_or([0.0; 2], |p| [p.layout_bounds.x, p.layout_bounds.y]);
    let physical = |rect: fret_render::Rect| mapping.physical_rect(rect.translated(offset));
    let mut clip = mapping
        .physical_content_rect()
        .intersection(physical(ui.tree.visual_bounds(node)?));
    // Placed layers start a new layout root. Restrict each axis only where
    // an ancestor actually clips that axis (e.g. a vertical scroll viewport).
    let mut ancestor = ui.tree.layout_box_parent(node);
    while let (Some(parent), Some(view)) = (ancestor, clip) {
        let [x, y] = ui.tree.clip_axes(parent);
        if x || y {
            let bounds = physical(ui.tree.visual_bounds(parent)?);
            clip = view.intersection(fret_render::Rect::new(
                if x { bounds.x } else { view.x },
                if y { bounds.y } else { view.y },
                if x { bounds.width } else { view.width },
                if y { bounds.height } else { view.height },
            ));
        }
        ancestor = ui.tree.layout_box_parent(parent);
    }
    if let Some(pane) = pane {
        clip = clip.and_then(|rect| rect.intersection(mapping.physical_rect(pane.clip)));
    }
    Some(match query {
        LayoutQuery::Range([start, end]) => {
            let mut bounds = if ui.tree.text_edit(node).is_some() {
                physical(
                    ui.tree
                        .bounds_for_range_utf16(node, Utf16Range::new(start, end), text)?,
                )
            } else {
                let custom = ui.custom_ime().filter(|s| s.node() == node)?;
                physical(custom.composition_area().unwrap_or(custom.cursor_area()))
            };
            bounds.width = bounds.width.max(1.0);
            let visible = clip.and_then(|clip| bounds.intersection(clip));
            let Some(rect) = visible else {
                return Some(Measurement::Bounds(
                    PhysicalRect {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    },
                    true,
                ));
            };
            Measurement::Bounds(
                PhysicalRect {
                    left: rect.x.floor() as i32,
                    top: rect.y.floor() as i32,
                    right: (rect.x + rect.width).ceil() as i32,
                    bottom: (rect.y + rect.height).ceil() as i32,
                },
                rect.x > bounds.x
                    || rect.y > bounds.y
                    || rect.x + rect.width < bounds.x + bounds.width
                    || rect.y + rect.height < bounds.y + bounds.height,
            )
        }
        LayoutQuery::Point { client, nearest } => {
            if ui.tree.text_edit(node).is_none() {
                return Some(Measurement::Index(None));
            }
            let [x, y] = client.map(|n| n as f32);
            let [lx, ly] = mapping.logical_point([x, y]);
            let point = [lx - offset[0], ly - offset[1]];
            if !nearest
                && (clip.is_none_or(|c| {
                    x < c.x || y < c.y || x >= c.x + c.width || y >= c.y + c.height
                }) || !ui.tree.point_passes_clips(node, point))
            {
                Measurement::Index(None)
            } else {
                Measurement::Index(Some(ui.tree.char_index_for_point_utf16(node, point, text)?))
            }
        }
    })
}

fn draft_and_selection(ui: &HostedSurface, node: NodeId) -> Option<(&str, [usize; 2])> {
    if let Some(edit) = ui.tree.text_edit(node) {
        let selection = edit.selection();
        let caret = edit.caret();
        let anchor = if caret == selection.start {
            selection.end
        } else {
            selection.start
        };
        return Some((
            edit.draft(),
            [edit.utf16_at_byte(anchor)?, edit.utf16_at_byte(caret)?],
        ));
    }
    let custom = ui.custom_ime().filter(|s| s.node() == node)?;
    Some((
        custom.surrounding_text(),
        custom.surrounding_selection_utf16(),
    ))
}

fn node_is_composing(ui: &HostedSurface, node: NodeId) -> bool {
    ui.tree.text_commit_is_ime(node)
        || ui
            .custom_ime()
            .is_some_and(|s| s.node() == node && s.is_composing())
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
        ui.tree
            .replace_and_select_utf16(ui.root, node, marked.unwrap_or(range), text, selection)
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
        if self
            .imm_document
            .is_some_and(|owner| self.stamp(surface, ui) != Some(owner))
            && (node_is_composing(ui, target.node) || platform.pop_event().is_some())
        {
            // A redraw must not re-stamp old native input onto a changed draft.
            return false;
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
                    .filter(|_| !node_is_composing(ui, target.node))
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
        if !platform.supports_surrounding_text() {
            self.imm_document = self.stamp(surface, ui);
        }
        if self.windows_area != Some(area) && platform.set_cursor_area(area) {
            self.windows_area = Some(area);
        }
        true
    }

    fn complete_imm32(&mut self, ui: &mut HostedSurface, platform: &mut impl Imm32Completion) {
        let Some(owner) = self.imm_document else {
            return;
        };
        if self.stamp(owner.surface, ui) != Some(owner) {
            return;
        }
        // No application callbacks or changes of focus between the synchronous
        // CPS_COMPLETE and delivery. The modal fence can already be closed.
        platform.complete_imm32();
        while let Some(event) = platform.pop_event() {
            if matches!(event, Win32ImeEvent::Enabled) {
                if self.accepts_phase(ImeWindowEvent::Enabled) {
                    ui.tree.resume_text_ime(ui.root, owner.occupant.node);
                }
                continue;
            }
            let Win32ImeEvent::Commit(text) = event else {
                continue;
            };
            if self.stamp(owner.surface, ui) != self.imm_document
                || !self.accepts_phase(ImeWindowEvent::Commit)
            {
                break;
            }
            let response = dispatch_surface_input_at(
                ui,
                &InputEvent::TextCommit(text.into()),
                fret_core::InputOrigin::Real,
                None,
                (None, None),
                Instant::now(),
                |_| None,
            );
            if response.suppressed || !response.consumed {
                break;
            }
            self.imm_document = self.stamp(owner.surface, ui);
            if self.imm_document.is_none() {
                break;
            }
        }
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
        let (event, consumed_key) = match event {
            Win32ImeEvent::ConsumedKey(terminal) => (*terminal, true),
            other => (other, false),
        };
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
                consumed_key,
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
            consumed_key,
        } = *input;
        let stamp = document.stamp;
        let node = stamp.occupant.node;
        let Some(target) = self
            .target
            .filter(|_| self.stamp(stamp.surface, ui) == Some(stamp))
        else {
            return InputResponse::default().with(|response| response.suppressed = true);
        };
        if target.custom {
            let marked = node_is_composing(ui, node);
            if matches!(edit, TsfEdit::Cancel) {
                ui.request_custom_ime_discard(node);
            }
            if let Some(phase) = phase {
                if consumed_key {
                    ui.tree.finish_ime_key_sequence(ui.root);
                }
                self.escape
                    .observe_phase(target, phase, marked, now, consumed_key);
            }
            return InputResponse::default().with(|response| {
                response.consumed = true;
                response.target = Some(node);
            });
        }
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
                    if consumed_key {
                        ui.tree.finish_ime_key_sequence(ui.root);
                    }
                    self.escape
                        .observe_phase(current, phase, marked, now, consumed_key);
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
    pub(in crate::session) fn complete_imm32(&mut self, ui: &mut HostedSurface) {
        if let Some(platform) = &mut self.windows_ime
            && self
                .ime
                .imm_document
                .is_some_and(|stamp| self.active == Some(stamp.surface))
        {
            self.ime.complete_imm32(ui, platform);
        }
    }

    pub(in crate::session) fn imm32_current(&self, ui: &HostedSurface) -> bool {
        self.ime
            .imm_document
            .is_none_or(|stamp| self.ime.stamp(stamp.surface, ui) == Some(stamp))
    }

    pub(in crate::session) fn accept_imm32_revision(
        &mut self,
        ui: &HostedSurface,
        stamp: ImeSessionStamp,
    ) {
        if self.ime.imm_document == Some(stamp) && self.matches_ime_owner(stamp, ui) {
            self.ime.imm_document = self.ime.stamp(stamp.surface, ui);
        }
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn settle_windows_ime(
        &mut self,
        ui: Option<&mut HostedSurface>,
        text: &mut fret_core::text::TextLayoutCache,
    ) {
        let Some((surface, ui)) = self.active.zip(ui).filter(|_| !self.retiring) else {
            return;
        };
        let ready = !self.occluded && ui.tree.has_settled_surface_layout(ui.root);
        let mapping = self.input_mapping();
        let area = if ready {
            super::ime_query_for(ui, text)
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
        } else if ready
            && let Some(platform) = &self.windows_ime
            && let Some(doc) = self.ime.tsf_document
            && self.ime.stamp(surface, ui) == Some(doc.stamp)
        {
            platform.measure_layout(|query| {
                measure_query(
                    ui,
                    doc.stamp.occupant.node,
                    text,
                    mapping,
                    self.pane_placement,
                    query,
                )
            });
        }
    }

    pub(super) fn invalidate_pending_windows_layout(
        &mut self,
        active: Option<(SurfaceId, &HostedSurface)>,
    ) {
        if self.has_windows_ime()
            && (self.ime.windows_area.is_some() || self.ime.tsf_document.is_some())
            && active.is_none_or(|(surface, ui)| {
                !ui.tree.has_settled_surface_layout(ui.root)
                    || !self.imm32_current(ui)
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
                if self.ime.accepts_phase(ImeWindowEvent::Enabled)
                    && self.ime.target.is_some_and(|t| !t.custom)
                {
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
            if let Some(target) = self.ime.target.filter(|t| t.custom)
                && let Some(next_stamp) = self.ime.stamp(stamp.surface, ui)
                && let Some((draft, _)) = draft_and_selection(ui, target.node)
            {
                self.ime.tsf_document = Some(TsfDocument {
                    stamp: next_stamp,
                    preedit: None,
                    committed_utf16_len: draft.encode_utf16().count(),
                });
                return;
            }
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
