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
    native_origin: usize,
    geometry: Option<fret_core::text::TextGeometryStamp>,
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

pub(in crate::session) struct WindowsImeInput {
    clauses: Vec<fret_core::text::PreeditClause>,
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
    fn set_stamp(&mut self, stamp: [u64; 4]);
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
    fn set_stamp(&mut self, stamp: [u64; 4]) {
        self.set_stamp(stamp);
    }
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
    let (rect, _) =
        super::desktop::DesktopLayout::new(mapping, pane).bounds(query.ime_anchor_rect())?;
    Some(PhysicalRect {
        left: rect.x.floor() as i32,
        top: rect.y.floor() as i32,
        right: (rect.x + rect.width).ceil() as i32,
        bottom: (rect.y + rect.height).ceil() as i32,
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
    let layout = super::desktop::DesktopLayout::new(mapping, pane).for_node(ui, node);
    Some(match query {
        LayoutQuery::Range([start, end]) => {
            let mut partial = false;
            let bounds = if ui.tree.text_edit(node).is_some() {
                ui.tree
                    .bounds_for_range_utf16(node, Utf16Range::new(start, end), text)?
            } else {
                let custom = ui.custom_ime().filter(|s| s.node() == node)?;
                let g = custom
                    .segments()
                    .filter(|g| {
                        g.range.start == start
                            && g.range.end <= end
                            && g.range.is_empty() == (start == end)
                    })
                    .max_by_key(|g| g.range.len())?;
                partial = g.range.end != end || g.clipped;
                g.rect
            };
            let Some((rect, clipped)) = layout.bounds(bounds) else {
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
                partial || clipped,
            )
        }
        LayoutQuery::Point { client, nearest } => {
            let [x, y] = client.map(|n| n as f32);
            let point = layout.local([x, y]);
            if !nearest
                && (layout.clip.is_none_or(|c| {
                    x < c.x || y < c.y || x >= c.x + c.width || y >= c.y + c.height
                }) || !ui.tree.point_passes_clips(node, point))
            {
                Measurement::Index(None)
            } else if let Some(custom) = ui.custom_ime().filter(|c| c.node() == node) {
                let distance = |r: fret_render::Rect| {
                    (point[0] - point[0].clamp(r.x, r.x + r.width))
                        .hypot(point[1] - point[1].clamp(r.y, r.y + r.height))
                };
                let hit = custom
                    .segments()
                    .filter(|g| {
                        g.hits != [None; 2]
                            && layout.bounds(g.rect).is_some()
                            && (nearest || distance(g.rect) == 0.)
                    })
                    .min_by(|a, b| distance(a.rect).total_cmp(&distance(b.rect)))
                    .and_then(|g| g.hits[usize::from(point[0] >= g.rect.x + g.rect.width * 0.5)]);
                Measurement::Index(hit)
            } else {
                Measurement::Index(Some(ui.tree.char_index_for_point_utf16(node, point, text)?))
            }
        }
    })
}

use super::desktop::draft_and_selection;

fn node_is_composing(ui: &HostedSurface, node: NodeId) -> bool {
    ui.tree.text_commit_is_ime(node)
        || ui
            .custom_ime()
            .is_some_and(|s| s.node() == node && s.is_composing())
}

/// Owned prediction across the call into application code. IMM32 has no ACP
/// store of its own, but still needs to reject dependent packets on rewrite.
pub(in crate::session) struct WindowsEdit {
    node: NodeId,
    origin: usize,
    text: Vec<u16>,
    selection: [usize; 2],
    mark: Option<std::ops::Range<usize>>,
    commit: Option<super::desktop::ExpectedCommit>,
}
impl ImeSessionStamp {
    pub(in crate::session) fn expected_windows_edit(
        self,
        ui: &HostedSurface,
        event: &InputEvent,
        range: Option<Utf16Range>,
    ) -> Option<WindowsEdit> {
        let node = self.occupant.node;
        let (draft, [a, b]) = draft_and_selection(ui, node)?;
        let custom = ui.custom_ime().filter(|s| s.node() == node);
        let origin = custom.map_or(0, |s| s.origin_utf16);
        let span = range
            .map(|r| r.start..r.end)
            .or_else(|| custom.and_then(|s| s.marked_utf16.clone()))
            .or_else(|| ui.tree.marked_range_utf16(node).map(|r| r.start..r.end))
            .unwrap_or(a.min(b)..a.max(b));
        let (value, selection, marking) = match event {
            InputEvent::ImePreedit {
                text,
                selection_utf16,
            } if !text.is_empty() => (text.as_str(), *selection_utf16, true),
            InputEvent::TextCommit(text) => (text.as_str(), None, false),
            _ => return None,
        };
        let mut text: Vec<_> = draft.encode_utf16().collect();
        text.get(span.clone())?;
        let n = value.encode_utf16().count();
        let [anchor, focus] = selection.map_or([n, n], |r| [r.start, r.end]);
        text.splice(span.clone(), value.encode_utf16());
        Some(WindowsEdit {
            node,
            origin,
            text,
            selection: [span.start + anchor, span.start + focus],
            mark: marking.then_some(span.start..span.start + n),
            commit: if let Some(s) = custom.filter(|s| {
                !marking && (s.expects_receipt || s.last_receipt.is_some() || s.linked_targets)
            }) {
                Some(super::desktop::ExpectedCommit::capture(
                    s, value, range, false,
                )?)
            } else {
                None
            },
        })
    }
}
impl WindowsEdit {
    pub(in crate::session) fn agrees(&self, ui: &HostedSurface) -> bool {
        let Some((draft, selection)) = draft_and_selection(ui, self.node) else {
            return false;
        };
        let custom = ui.custom_ime().filter(|s| s.node() == self.node);
        let text: Vec<_> = draft.encode_utf16().collect();
        if custom.is_none() && text.len() != self.text.len() {
            return false;
        }
        let expected = super::desktop::Window {
            origin: self.origin,
            text: &self.text,
            selection: self.selection,
            mark: self.mark.clone(),
        };
        let actual = super::desktop::Window {
            origin: custom.map_or(0, |s| s.origin_utf16),
            text: &text,
            selection,
            mark: custom.map_or_else(
                || {
                    ui.tree
                        .marked_range_utf16(self.node)
                        .map(|r| r.start..r.end)
                },
                |s| s.marked_utf16.clone(),
            ),
        };
        if let Some(commit) = &self.commit {
            return custom.is_some_and(|s| commit.verify(s))
                && (commit.parallel || expected.agrees(&actual));
        }
        expected.agrees(&actual)
    }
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

    fn prepare_preedit(&mut self, ui: &mut HostedSurface, replacement: Option<Utf16Range>) -> bool {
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
        ui.tree.text_commit_is_ime(node)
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
        let Some(publication) = self.editor_stamp(surface, ui) else {
            return false;
        };
        if self.windows_stamp.is_none()
            || (self.tsf_document.is_some_and(|d| d.stamp != publication)
                || self.imm_document.is_some_and(|s| s != publication))
        {
            self.windows_stamp = Some(publication.token());
            platform.set_stamp(publication.token());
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
                        native_origin: ui.custom_ime().map_or(0, |s| s.origin_utf16),
                        geometry: ui
                            .custom_ime()
                            .and_then(|s| s.input_stamp())
                            .map(|s| s.geometry),
                        preedit: None,
                        committed_utf16_len: draft.encode_utf16().count(),
                    });
                } else if platform.supports_surrounding_text() {
                    return false;
                }
            }
        }
        if let Some(doc) = &mut self.tsf_document {
            let geometry = ui
                .custom_ime()
                .and_then(|s| s.input_stamp())
                .map(|s| s.geometry);
            if doc.geometry != geometry {
                doc.geometry = geometry;
                platform.set_cursor_area(None);
                self.windows_area = None;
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
        if owner.typed() || self.stamp(owner.surface, ui) != Some(owner) {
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
        let mut clauses = Vec::new();
        let (event, edit, phase) = match event {
            Win32ImeEvent::Preedit {
                text,
                selection_utf8,
                replacement_utf16,
                clauses: runs,
            } => {
                clauses = super::desktop::windows_clauses(&text, selection_utf8, runs);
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
                clauses,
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
            clauses: _,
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
                if text.is_empty() {
                    let response = direct(document.clear_preedit(ui));
                    expected_epoch = ui.tree.text_ime_epoch(node);
                    (response, None)
                } else {
                    if !document.prepare_preedit(ui, range) {
                        return direct(false);
                    }
                    expected_epoch = ui.tree.text_ime_epoch(node);
                    let Some(expected) = stamp.expected_windows_edit(ui, event, None) else {
                        return direct(false);
                    };
                    let response = dispatch(ui);
                    if !expected.agrees(ui) {
                        return direct(false);
                    }
                    (response, None)
                }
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

    pub(in crate::session) fn complete_imm32_before_input(
        &mut self,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut fret_core::text::TextLayoutCache,
    ) {
        let Some(owner) = self.ime.imm_document.filter(|s| s.typed()) else {
            self.complete_imm32(ui);
            return;
        };
        if !self.matches_ime_session(owner, ui) {
            return;
        }
        if let Some(platform) = &mut self.windows_ime {
            platform.complete_imm32();
        }
        // CPS_COMPLETE has returned. No HIMC or adapter borrow spans application dispatch.
        while let Some(event) = self.pop_windows_ime() {
            let Win32ImeEvent::Commit(value) = event else {
                continue;
            };
            let Some(current) = self
                .ime
                .imm_document
                .filter(|s| self.matches_ime_session(*s, ui))
            else {
                break;
            };
            if !self.ime.accepts_phase(ImeWindowEvent::Commit) {
                break;
            }
            if !self.ime.commit_custom_imm32(current, ui, app, text, value) {
                self.reject_native_edit(ui);
                break;
            }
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
            super::desktop::caret_query(ui, text)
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
        while let Some((stamp, event)) = self.windows_ime.as_mut()?.pop_stamped() {
            if self.ime.windows_stamp == Some(stamp) {
                return Some(event);
            }
        }
        None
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
            self.reject_native_edit(ui);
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
            _ => match self.ime.admit_tsf_input(stamp, event) {
                Some((event, edit)) => Some((event, stamp, edit)),
                None => {
                    self.reject_native_edit(ui);
                    None
                }
            },
        }
    }
}
impl ImeCache {
    fn custom_tsf_input(
        &mut self,
        ui: &mut HostedSurface,
        input: &WindowsImeInput,
        event: &InputEvent,
        app: &mut impl crate::session::HostApp,
        text: &mut fret_core::text::TextLayoutCache,
        reconcile: impl FnOnce(
            &crate::CustomImeSnapshot,
        ) -> fret_platform_windows::store::Reconciliation,
    ) -> bool {
        use fret_core::text::TextInputRequest;
        let stamp = input.document.stamp;
        let node = stamp.occupant.node;
        if self.stamp(stamp.surface, ui) != Some(stamp) {
            return false;
        }
        let Some(snapshot) = ui.custom_ime() else {
            return false;
        };
        let origin = input.document.native_origin;
        let Some(expected) = snapshot.input_stamp() else {
            return false;
        };
        let mut document = input.document;
        if matches!(input.edit, TsfEdit::Commit) && document.preedit.is_none() {
            return false;
        }
        let mut current = stamp;
        let mut range = match input.edit {
            TsfEdit::Preedit(r) => r,
            TsfEdit::Replace(r, _) => Some(r),
            _ => None,
        };
        if let Some(r) = range {
            if !document.valid_range(r) {
                return false;
            }
            if let Some(mark) = document.preedit {
                if mark.range == r {
                    // TSF offsets refer to the committed document. A repeated
                    // range owns the existing mark, not a new projected span.
                    range = None;
                } else {
                    if !app.custom_text_input(
                        stamp.surface,
                        ui,
                        node,
                        TextInputRequest::CancelComposition { expected },
                    ) {
                        return false;
                    }
                    app.sync_custom_ime(stamp.surface, ui, text);
                    let Some(next) = self
                        .stamp(stamp.surface, ui)
                        .filter(|_| self.matches_owner(stamp, ui))
                    else {
                        return false;
                    };
                    if ui.custom_ime().is_none_or(|s| {
                        s.input_stamp().is_none_or(|s| {
                            s.target != expected.target
                                || s.content.doc_id != expected.content.doc_id
                        })
                    }) {
                        return false;
                    }
                    current = next;
                    document.preedit = None;
                }
            }
        }
        if matches!(event,InputEvent::ImePreedit{text,..} if !text.is_empty())
            && document.preedit.is_none()
        {
            let Some((_, [a, b])) = draft_and_selection(ui, node) else {
                return false;
            };
            document.preedit = Some(TsfPreedit {
                range: range.unwrap_or(Utf16Range::new(a.min(b), a.max(b))),
                selection_before: [a, b],
            });
        }
        let Some(before) = ui.custom_ime() else {
            return false;
        };
        let base = before.origin_utf16;
        let local = |i| origin.checked_add(i)?.checked_sub(base);
        let range = if let Some(r) = range {
            let (Some(a), Some(b)) = (local(r.start), local(r.end)) else {
                return false;
            };
            Some(Utf16Range::new(a, b))
        } else {
            None
        };
        // Only an active mark above can consume an explicit ACP range.
        let expected_edit = current.expected_windows_edit(ui, event, range);
        if expected_edit.is_none() && matches!(event, InputEvent::TextCommit(_)) {
            return false;
        }
        if !matches!(input.edit, TsfEdit::Select(_)) {
            let Some(request) =
                super::desktop::custom_request(ui, current, event, range, &input.clauses)
            else {
                return false;
            };
            if !app.custom_text_input(stamp.surface, ui, node, request) {
                return false;
            }
            app.sync_custom_ime(stamp.surface, ui, text);
        }
        let Some(s) = ui.custom_ime().filter(|s| s.node() == node) else {
            return false;
        };
        let Some(next) = s
            .input_stamp()
            .filter(|s| s.target == expected.target && s.content.doc_id == expected.content.doc_id)
        else {
            return false;
        };
        if expected_edit
            .as_ref()
            .map_or_else(|| s.is_composing(), |edit| !edit.agrees(ui))
        {
            return false;
        }
        let linked_commit = expected_edit
            .as_ref()
            .is_some_and(|e| e.commit.as_ref().is_some_and(|c| c.parallel));
        let receipt = if linked_commit {
            s.last_receipt.as_ref()
        } else {
            None
        };
        let selection = match input.edit {
            TsfEdit::Select(selection) | TsfEdit::Replace(_, selection) => {
                let Some(desired) = super::desktop::post_selection(s, origin, selection, receipt)
                else {
                    return false;
                };
                Some(desired)
            }
            _ => None,
        };
        if let Some([a, b]) = selection
            && s.surrounding_selection_utf16()
                .map(|i| s.origin_utf16.checked_add(i))
                != [Some(a), Some(b)]
        {
            let request = TextInputRequest::SetSelection {
                expected_target: next.target,
                expected_content: next.content,
                selection_utf16: [a, b],
            };
            if !app.custom_text_input(stamp.surface, ui, node, request) {
                return false;
            }
            app.sync_custom_ime(stamp.surface, ui, text);
        }
        let Some(s) = ui.custom_ime().filter(|s| {
            s.node() == node
                && s.input_stamp().is_some_and(|s| {
                    s.target == expected.target && s.content.doc_id == expected.content.doc_id
                })
        }) else {
            return false;
        };
        if selection.is_some_and(|sel| {
            sel.map(Some)
                != s.surrounding_selection_utf16()
                    .map(|i| s.origin_utf16.checked_add(i))
        }) || !self.matches_owner(stamp, ui)
        {
            return false;
        }
        let Some(accepted) = self.stamp(stamp.surface, ui) else {
            return false;
        };
        document.stamp = accepted;
        if !s.is_composing() {
            document.preedit = None;
            if !linked_commit && let InputEvent::TextCommit(value) = event {
                let replaced = match input.edit {
                    TsfEdit::Replace(r, _) => r.end - r.start,
                    TsfEdit::Commit => {
                        let Some(m) = input.document.preedit else {
                            return false;
                        };
                        m.range.end - m.range.start
                    }
                    _ => return false,
                };
                document.committed_utf16_len =
                    document.committed_utf16_len - replaced + value.encode_utf16().count();
            }
        }
        let result = reconcile(s);
        if !document.reconcile_custom(s, linked_commit, result) {
            return false;
        }
        self.tsf_document = Some(document);
        true
    }
}
impl NativeWindow {
    pub(in crate::session) fn apply_windows_ime_input(
        &mut self,
        ui: &mut HostedSurface,
        input: &WindowsImeInput,
        event: &InputEvent,
        now: Instant,
        app: &mut impl crate::session::HostApp,
        text: &mut fret_core::text::TextLayoutCache,
    ) -> InputResponse {
        if input.document.stamp.typed()
            && (self.active != Some(input.document.stamp.surface)
                || self.windows_ime.as_ref().is_none_or(|platform| {
                    !self.ime.custom_tsf_input(ui, input, event, app, text, |s| {
                        platform.reconcile(
                            s.surrounding_text(),
                            s.surrounding_selection_utf16(),
                            s.marked_utf16.clone(),
                        )
                    })
                }))
        {
            return InputResponse::default().with(|r| r.suppressed = true);
        }
        let response = if input.document.stamp.typed() {
            if input.consumed_key {
                ui.tree.finish_ime_key_sequence(ui.root);
            }
            InputResponse::default().with(|r| {
                r.consumed = true;
                r.target = Some(input.document.stamp.occupant.node);
            })
        } else {
            let response = self.ime.apply_tsf_input(ui, input, event, now);
            if response.consumed && !response.suppressed {
                ui.record_native_preedit(input.document.stamp, &input.clauses);
            }
            response
        };
        self.invalidate_ime_area();
        self.request_redraw();
        response
    }

    pub(in crate::session) fn finish_windows_ime_input(
        &mut self,
        stamp: ImeSessionStamp,
        ui: &mut HostedSurface,
    ) -> bool {
        if !self.matches_ime_owner(stamp, ui) {
            return false;
        }
        if self.ime.tsf_document.is_none() && self.ime.ime_session_epoch == stamp.ime_session_epoch
        {
            if let Some(target) = self.ime.target.filter(|t| t.custom && !stamp.typed())
                && let Some(next_stamp) = self.ime.stamp(stamp.surface, ui)
                && let Some((draft, _)) = draft_and_selection(ui, target.node)
            {
                self.ime.tsf_document = Some(TsfDocument {
                    stamp: next_stamp,
                    native_origin: 0,
                    geometry: None,
                    preedit: None,
                    committed_utf16_len: draft.encode_utf16().count(),
                });
                return true;
            }
            return false;
        }
        self.ime
            .tsf_document
            .is_some_and(|doc| self.matches_ime_session(doc.stamp, ui))
    }

    #[cfg(all(test, feature = "native-ime-replay"))]
    pub(in crate::session) fn replay_shadow(&self, expected: &str, queue: bool) {
        use fret_platform_windows::store::{LockAccess, LockRequest};
        self.windows_ime.as_ref().unwrap().with_test_store(|store| {
            assert!(!store.has_events());
            assert_eq!(
                store.request_lock(LockAccess::Read, true, false),
                LockRequest::Granted
            );
            assert_eq!(String::from_utf16(store.text().unwrap()).unwrap(), expected);
            store.finish_lock();
            if queue {
                for (range, unit) in [(1..1, b'X'), (1..2, b'Z')] {
                    assert_eq!(
                        store.request_lock(LockAccess::ReadWrite, true, false),
                        LockRequest::Granted
                    );
                    store.replace(range, &[u16::from(unit)]).unwrap();
                    store.finish_lock();
                }
                assert!(store.has_events());
            }
        });
    }

    #[cfg(all(test, feature = "backend-cpu"))]
    pub(in crate::session) fn use_synthetic_winit_ime(&mut self) {
        self.windows_ime = None;
        self.fake_winit_ime = true;
    }
}

impl TsfDocument {
    fn reconcile_custom(
        &mut self,
        s: &crate::CustomImeSnapshot,
        linked_commit: bool,
        result: fret_platform_windows::store::Reconciliation,
    ) -> bool {
        use fret_platform_windows::store::Reconciliation;
        match result {
            Reconciliation::Rejected => return false,
            Reconciliation::Deferred if linked_commit => return false,
            Reconciliation::Deferred => (),
            Reconciliation::Published => {
                self.native_origin = s.origin_utf16;
                self.committed_utf16_len = s.surrounding_text().encode_utf16().count();
                if let (Some(pre), Some(mark)) = (&mut self.preedit, &s.marked_utf16) {
                    let replaced = pre.range.end - pre.range.start;
                    pre.range = Utf16Range::new(mark.start, mark.start + replaced);
                    self.committed_utf16_len = self.committed_utf16_len - mark.len() + replaced;
                }
            }
        }
        true
    }
}

impl ImeCache {
    // Synchronous CPS_COMPLETE must use the same receipt check as normal IMM32 dispatch.
    fn commit_custom_imm32(
        &mut self,
        owner: ImeSessionStamp,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut fret_core::text::TextLayoutCache,
        value: String,
    ) -> bool {
        let event = InputEvent::TextCommit(value.into());
        let Some(expected) = owner.expected_windows_edit(ui, &event, None) else {
            return false;
        };
        let Some(request) = ui
            .custom_ime()
            .and_then(|s| crate::text_surface::ime_request(s, &event))
        else {
            return false;
        };
        if !app.custom_text_input(owner.surface, ui, owner.occupant.node, request) {
            return false;
        }
        app.sync_custom_ime(owner.surface, ui, text);
        let Some(next) = self.stamp(owner.surface, ui) else {
            return false;
        };
        if next.occupant != owner.occupant
            || next.ime_session_epoch != owner.ime_session_epoch
            || !owner.same_document(next)
            || !expected.agrees(ui)
        {
            return false;
        }
        self.imm_document = Some(next);
        true
    }
}

#[test]
fn linked_imm32_completion_advances_the_same_document() {
    use crate::session::HostApp;
    let id = SurfaceId::ROOT;
    for primary in [Some(0), Some(1), None] {
        let (mut ui, mut text, mut app, node) = primary.map_or_else(
            super::ime_session_tests::hosted_linked_editor,
            super::ime_session_tests::linked_editor,
        );
        let event = InputEvent::ImePreedit {
            text: "拼".into(),
            selection_utf16: None,
        };
        let req = crate::text_surface::ime_request(ui.custom_ime().unwrap(), &event).unwrap();
        assert!(app.custom_text_input(id, &mut ui, node, req));
        app.sync_custom_ime(id, &mut ui, &mut text);
        let mut cache = ImeCache {
            target: ImeTarget::current(id, &ui),
            occupant: ui.tree.occupant_id(node),
            ..Default::default()
        };
        cache.handoff.enabled_for(cache.target);
        let stamp = cache.admit_event(id, &ui, &Ime::Enabled).unwrap();
        cache.imm_document = Some(stamp);
        assert!(cache.commit_custom_imm32(stamp, &mut ui, &mut app, &mut text, "值🚀".into()));
        let next = cache.imm_document.unwrap();
        assert_ne!(stamp.doc_revision, next.doc_revision);
        assert_eq!(cache.stamp(id, &ui), Some(next));
        assert_eq!(next.ime_session_epoch, stamp.ime_session_epoch);
        assert_eq!(app.0.rope(), "值🚀|值🚀");
    }
}

#[test]
fn linked_tsf_reconciles_live_acp_origin_length_and_rejects_dependent_packets() {
    use fret_platform_windows::store::{LockAccess, LockRequest, Reconciliation, TextStore};
    for second in [false, true] {
        for value in ["值🚀", ""] {
            let (mut ui, _, _) = super::ime_session_tests::editors_with_text("");
            let node = ui.root;
            let stamp = ImeSessionStamp {
                surface: SurfaceId::ROOT,
                occupant: ui.tree.occupant_id(node).unwrap(),
                ime_session_epoch: 9,
                doc_revision: super::SessionDocRevision::Custom(1, None),
            };
            let mut document = TsfDocument {
                stamp,
                preedit: None,
                committed_utf16_len: 3,
                native_origin: 10,
                geometry: None,
            };
            let pos = if second { 2 } else { 0 };
            let mut before = crate::CustomImeSnapshot::new(node, 1, 1, Default::default())
                .with_surrounding("x|x", pos, pos + 1);
            before.origin_utf16 = 10;
            before.linked_targets = true;
            let mut source = fret_core::TextInputStamp::default();
            source.content.doc_rev = 1;
            let target = Utf16Range::new(10 + pos, 11 + pos);
            before.committed_target = Some(target);
            before.stamp = Some(source);
            ui.set_custom_ime(Some(before));
            let mut expected = stamp
                .expected_windows_edit(&ui, &InputEvent::TextCommit(value.into()), None)
                .unwrap();
            let draft = format!("{value}|{value}");
            let caret = if second { draft.len() } else { value.len() };
            let mut live = crate::CustomImeSnapshot::new(node, 2, 1, Default::default())
                .with_surrounding(&draft, caret, caret);
            live.origin_utf16 = 14;
            live.linked_targets = true;
            let mut next = source;
            next.content.doc_rev = 2;
            live.stamp = Some(next);
            live.last_receipt = Some(fret_core::text::TextInputCommitReceipt::new(
                source,
                2,
                target,
                value.into(),
                live.surrounding_selection_utf16().map(|i| i + 14),
                if second {
                    value.encode_utf16().count() as isize - 1
                } else {
                    0
                },
                true,
            ));
            ui.set_custom_ime(Some(live));
            let live = ui.custom_ime().unwrap();
            assert!(expected.agrees(&ui));
            expected.commit = None;
            assert!(!expected.agrees(&ui));
            assert!(!document.reconcile_custom(live, true, Reconciliation::Deferred));
            let mut shadow = TextStore::default();
            shadow.enable();
            assert_eq!(shadow.pop_event(), Some(Win32ImeEvent::Enabled));
            shadow.publish("x|x", [pos, pos + 1]).unwrap();
            for cancel in [true, false] {
                assert_eq!(
                    shadow.request_lock(LockAccess::ReadWrite, true, false),
                    LockRequest::Granted
                );
                assert!(shadow.start_composition(pos..pos + 1));
                shadow
                    .replace(pos..pos + 1, &"拼🚀".encode_utf16().collect::<Vec<_>>())
                    .unwrap();
                shadow.finish_lock();
                assert!(
                    matches!(shadow.pop_event(),Some(Win32ImeEvent::Preedit{text,..}) if text=="拼🚀")
                );
                assert_eq!(
                    shadow.request_lock(LockAccess::ReadWrite, true, false),
                    LockRequest::Granted
                );
                let terminal = if cancel { "x" } else { value };
                shadow
                    .replace(pos..pos + 3, &terminal.encode_utf16().collect::<Vec<_>>())
                    .unwrap();
                if cancel {
                    shadow.set_selection([pos, pos + 1]).unwrap();
                }
                shadow.end_composition();
                shadow.finish_lock();
                if cancel {
                    assert_eq!(shadow.pop_event(), Some(Win32ImeEvent::Cancel));
                } else if value.is_empty() {
                    assert!(
                        matches!(shadow.pop_event(), Some(Win32ImeEvent::ReplaceRange {text,..}) if text.is_empty())
                    );
                } else {
                    assert_eq!(
                        shadow.pop_event(),
                        Some(Win32ImeEvent::Commit(value.into()))
                    );
                }
            }
            shadow
                .reconcile(&draft, live.surrounding_selection_utf16(), None)
                .unwrap();
            assert!(document.reconcile_custom(live, true, Reconciliation::Published));
            assert_eq!(document.native_origin, 14);
            assert_eq!(document.committed_utf16_len, draft.encode_utf16().count());
            assert_eq!(
                shadow.request_lock(LockAccess::Read, true, false),
                LockRequest::Granted
            );
            assert_eq!(
                shadow.selection().unwrap(),
                live.surrounding_selection_utf16()
            );
            assert_eq!(
                shadow.text().unwrap(),
                draft.encode_utf16().collect::<Vec<_>>()
            );
            shadow.finish_lock();
        }
    }
}

#[cfg(test)]
mod tests;

#[test]
fn explicit_acp_replace_matching_primary_never_grants_mirrors() {
    use crate::session::HostApp;
    use fret_core::text::TextInputTarget;
    use fret_editor::{CompletionItem, CompletionSession, EditorView};
    use fret_platform_windows::store::{LockAccess, LockRequest, Reconciliation, TextStore};
    let id = SurfaceId::ROOT;
    let (mut ui, mut text, mut app, node) = super::ime_session_tests::linked_editor(0);
    let target = app.0.input_status().stamp().target;
    app.0 = EditorView::default();
    app.0.attach_input(target);
    app.0.start_completion(CompletionSession::new(
        vec![CompletionItem::snippet("x", "${1:x}|$1$0")],
        "",
    ));
    app.0.commit_completion_with_outcome(1).unwrap();
    app.sync_custom_ime(id, &mut ui, &mut text);
    assert_eq!(app.0.selection().primary().range(), 0..1);
    assert!(ui.custom_ime().unwrap().linked_targets);
    let mut cache = ImeCache {
        target: ImeTarget::current(id, &ui),
        occupant: ui.tree.occupant_id(node),
        ..Default::default()
    };
    cache.handoff.enabled_for(cache.target);
    let stamp = cache.admit_event(id, &ui, &Ime::Enabled).unwrap();
    cache.tsf_document = Some(TsfDocument {
        stamp,
        preedit: None,
        committed_utf16_len: 3,
        native_origin: 0,
        geometry: None,
    });
    let mut shadow = TextStore::default();
    shadow.enable();
    assert_eq!(shadow.pop_event(), Some(Win32ImeEvent::Enabled));
    shadow.publish("x|x", [0, 1]).unwrap();
    assert_eq!(
        shadow.request_lock(LockAccess::ReadWrite, true, false),
        LockRequest::Granted
    );
    shadow.replace(0..1, &[u16::from(b'q')]).unwrap();
    shadow.finish_lock();
    let packet = shadow.pop_event().unwrap();
    assert!(matches!(&packet,Win32ImeEvent::ReplaceRange{range,..} if *range==(0..1)));
    let (event, input) = cache.admit_tsf_input(stamp, packet).unwrap();
    assert!(
        cache.custom_tsf_input(&mut ui, &input, &event, &mut app, &mut text, |s| {
            shadow
                .reconcile(
                    s.surrounding_text(),
                    s.surrounding_selection_utf16(),
                    s.marked_utf16.clone(),
                )
                .unwrap();
            Reconciliation::Published
        })
    );
    assert_eq!(app.0.rope(), "q|x");
    assert!(!app.0.last_commit_receipt().unwrap().linked_mirrors());
    assert!(cache.tsf_document.unwrap().preedit.is_none());
}

#[test]
fn approved_tsf_composition_reconciles_both_mirrors() {
    use fret_platform_windows::store::{Reconciliation, TextStore};
    let id = SurfaceId::ROOT;
    let (mut ui, mut text, mut app, node) = super::ime_session_tests::hosted_linked_editor();
    let mut cache = ImeCache {
        target: ImeTarget::current(id, &ui),
        occupant: ui.tree.occupant_id(node),
        ..Default::default()
    };
    cache.handoff.enabled_for(cache.target);
    let stamp = cache.admit_event(id, &ui, &Ime::Enabled).unwrap();
    cache.tsf_document = Some(TsfDocument {
        stamp,
        preedit: None,
        committed_utf16_len: 3,
        native_origin: 0,
        geometry: None,
    });
    let mut shadow = TextStore::default();
    shadow.enable();
    shadow.pop_event();
    shadow.publish("x|x", [0, 1]).unwrap();
    for packet in [
        Win32ImeEvent::Preedit {
            text: "拼".into(),
            selection_utf8: None,
            replacement_utf16: Some(0..1),
            clauses: vec![],
        },
        Win32ImeEvent::Commit("值🚀".into()),
    ] {
        let stamp = cache.tsf_document.unwrap().stamp;
        let (event, input) = cache.admit_tsf_input(stamp, packet).unwrap();
        assert!(
            cache.custom_tsf_input(&mut ui, &input, &event, &mut app, &mut text, |s| {
                if !s.is_composing() {
                    shadow
                        .reconcile(s.surrounding_text(), s.surrounding_selection_utf16(), None)
                        .unwrap();
                }
                Reconciliation::Published
            })
        );
    }
    assert_eq!(app.0.rope(), "值🚀|值🚀");
    assert_eq!(cache.tsf_document.unwrap().committed_utf16_len, 7);
}
