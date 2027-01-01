use std::fmt;

use fret_core::{
    ChangeSource, InputContext, InputDeviceId, InputEvent, InputResponse, KeyCode, KeyStroke,
    NodeId, OccupantId, SeatId, SeatStamp, UiTree,
    input::ShortcutPlatform,
    text::{DocRevision, ImePurpose, TextLayoutCache, Utf16Range},
};
use fret_render::Rect;
use unicode_segmentation::UnicodeSegmentation;

use super::BrowserCoordinates;

const SURROUNDING_GRAPHEMES: usize = 64;
const COMPOSITION_TAIL_NS: u64 = 100_000_000;

/// A textarea value and selection, relative to a grapheme-aligned document window.
#[derive(Clone, PartialEq, Eq)]
pub struct SurroundingText {
    text: String,
    document_start_utf16: usize,
    selection_utf16: Utf16Range,
    selection_backward: bool,
}

impl SurroundingText {
    /// UTF-8 text mirrored into the proxy control.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// UTF-16 offset of the excerpt in the document.
    pub fn document_start_utf16(&self) -> usize {
        self.document_start_utf16
    }

    /// Selection in UTF-16 units relative to the excerpt.
    pub fn selection_utf16(&self) -> Utf16Range {
        self.selection_utf16
    }

    /// Whether the focus endpoint precedes the anchor.
    pub fn selection_backward(&self) -> bool {
        self.selection_backward
    }
}

impl fmt::Debug for SurroundingText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SurroundingText")
            .field("document_start_utf16", &self.document_start_utf16)
            .field("selection_utf16", &self.selection_utf16)
            .finish_non_exhaustive()
    }
}

/// Current fixed-position textarea projection in visual viewport CSS coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct ImeProxySnapshot {
    /// Editor occupant owning this projection.
    pub target: OccupantId,
    /// Caret rectangle in visual viewport CSS pixels.
    pub caret_css: Rect,
    /// Suggested HTML input mode.
    pub input_mode: &'static str,
    /// Optional virtual keyboard action label.
    pub enter_key_hint: Option<&'static str>,
    /// Leave the textarea's value and selection alone during an active DOM composition.
    pub surrounding: Option<SurroundingText>,
    purpose: ImePurpose,
}

impl ImeProxySnapshot {
    /// Preserve native keyboard focus on iOS without triggering Safari's input zoom.
    pub const FONT_SIZE_PX: u8 = 16;

    /// Input purpose reported by the focused editor.
    pub fn purpose(&self) -> ImePurpose {
        self.purpose
    }

    /// Suggested `autocomplete` attribute for the hidden IME proxy textarea.
    pub fn autocomplete(&self) -> Option<&'static str> {
        matches!(self.purpose, ImePurpose::Password).then_some("off")
    }

    /// Suggested `autocorrect` attribute for the hidden IME proxy textarea.
    pub fn autocorrect(&self) -> Option<&'static str> {
        (!matches!(self.purpose, ImePurpose::Normal)).then_some("off")
    }

    /// Suggested `autocapitalize` attribute for the hidden IME proxy textarea.
    pub fn autocapitalize(&self) -> Option<&'static str> {
        (!matches!(self.purpose, ImePurpose::Normal)).then_some("off")
    }

    /// Suggested `spellcheck` attribute for the hidden IME proxy textarea.
    pub fn spellcheck(&self) -> Option<&'static str> {
        (!matches!(self.purpose, ImePurpose::Normal)).then_some("false")
    }
}

/// The action to take synchronously while still in the original key handler.
#[derive(Debug, Clone, PartialEq)]
pub enum BrowserKeyDown {
    /// Send the translated event to the UI tree.
    Dispatch(InputEvent),
    /// Allow the browser to deliver composition, text input or a native clipboard event.
    BrowserDefault,
    /// Suppress the browser's default key handling.
    PreventDefault,
}

/// DOM editing phase used to avoid duplicate text delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserInputPhase {
    /// Notification before the DOM value changes.
    BeforeInput {
        /// Whether the browser allows cancellation of this edit.
        cancelable: bool,
    },
    /// Notification after the DOM value changed.
    Input,
}

/// Normalized DOM input types. Clipboard and composition events have their own handlers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserTextEdit<'a> {
    /// Insert the supplied text.
    Insert(&'a str),
    /// Delete toward the start of the document.
    DeleteBackward,
    /// Delete toward the end of the document.
    DeleteForward,
    /// Insert a line break.
    LineBreak,
    /// Defer to the composition handlers.
    Composition,
    /// Defer to the clipboard handlers.
    Clipboard,
}

/// Result of translating a DOM text edit.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct BrowserTextResult {
    /// Whether to call `preventDefault` on this event.
    pub prevent_default: bool,
    /// Whether the edit was handled by the proxy.
    pub consumed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EditorSession {
    seat: SeatStamp,
    root: NodeId,
    target: OccupantId,
    focus_revision: u64,
    incarnation: u64,
}

impl EditorSession {
    fn current(tree: &UiTree, root: NodeId, seat: SeatId) -> Option<Self> {
        let id = tree.ime_target_for_seat(root, seat)?;
        let edit = tree.text_edit(id)?;
        Some(Self {
            seat: tree.seat_stamp(seat),
            root,
            target: tree.occupant_id(id)?,
            focus_revision: tree.focus_revision_for_seat(seat),
            incarnation: edit.editor_incarnation(),
        })
    }
}

/// Tracks the focused editor and reconciles browser text and composition events.
#[derive(Debug, Default)]
pub struct ImeProxy {
    seat: SeatId,
    editor: Option<EditorSession>,
    composition: Option<DocRevision>,
    enter_lock: Option<u64>,
    held_enter: bool,
}

impl ImeProxy {
    /// Creates an unbound proxy for one keyboard seat.
    pub fn with_seat(seat: SeatId) -> Self {
        Self {
            seat,
            ..Self::default()
        }
    }

    /// The seat used for editor ownership, key dispatch and geometry.
    pub fn seat(&self) -> SeatId {
        self.seat
    }

    /// Invalidates the DOM binding on a seat change. Blur first to discard an active mark.
    pub fn set_seat(&mut self, seat: SeatId) {
        if self.seat != seat {
            *self = Self::with_seat(seat);
        }
    }

    fn context(&self, root: NodeId) -> InputContext<'static> {
        InputContext {
            surface: root,
            seat: self.seat,
            device: InputDeviceId::DEFAULT,
            hit_filter: None,
        }
    }

    /// Routes a BrowserKeyDown::Dispatch event or its key release to this proxy's seat.
    pub fn dispatch_key(
        &self,
        tree: &mut UiTree,
        root: NodeId,
        event: InputEvent,
    ) -> InputResponse {
        tree.dispatch_input_with_context(self.context(root), event.into(), None, None, None)
    }

    /// In the primary `pointerdown` handler, dispatch the pointer first and call this while
    /// still in the same turn. `focus` calls `preventDefault()` and focuses the textarea with
    /// `{ preventScroll: true }`. A hit on an eligible editor must agree with retained focus.
    pub fn focus_on_pointer_down(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        point: [f32; 2],
        focus: impl FnOnce(OccupantId),
    ) -> bool {
        let Some(hit) = self.context(root).hit_at(tree, point) else {
            return false;
        };
        let Some(editor) = EditorSession::current(tree, root, self.seat).filter(|editor| {
            editor.target.node() == hit
                || (hit != root
                    && std::iter::successors(Some(hit), |&node| tree.parent(node))
                        .take_while(|&node| node != root)
                        .any(|node| {
                            tree.pointer_focus_target_for_seat(root, self.seat, node)
                                == Some(editor.target.node())
                        }))
        }) else {
            return false;
        };
        self.bind(Some(editor));
        focus(editor.target);
        true
    }

    /// Updates geometry and keyboard hints after layout. Programmatic focus (including ARIA
    /// focus) can bind the proxy through this same projection.
    pub fn synchronize(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        text: &mut TextLayoutCache,
        coordinates: BrowserCoordinates,
    ) -> Option<ImeProxySnapshot> {
        let editor = EditorSession::current(tree, root, self.seat);
        self.bind(editor);
        let editor = editor?;
        let query = tree.ime_query_for_seat(root, self.seat, text)?;
        let edit = tree.text_edit(query.node())?;
        let config = edit.config()?;
        let input_mode = config.input_mode.map_or(
            match query.purpose() {
                ImePurpose::Normal | ImePurpose::Password => "text",
                ImePurpose::Number => "numeric",
                ImePurpose::Decimal => "decimal",
                ImePurpose::Email => "email",
                ImePurpose::Url => "url",
                ImePurpose::Phone => "tel",
                ImePurpose::Search => "search",
            },
            |mode| mode.as_str(),
        );
        let surrounding = (self.composition.is_none() && query.marked_range_utf16().is_none())
            .then(|| {
                if query.purpose() == ImePurpose::Password {
                    surrounding_text("", 0, 0..0)
                } else {
                    surrounding_text(edit.draft(), edit.caret(), edit.selection())
                }
            });
        Some(ImeProxySnapshot {
            target: editor.target,
            caret_css: coordinates.css_rect(query.cursor_area()),
            input_mode,
            enter_key_hint: config.enter_key_hint.map(|hint| hint.as_str()),
            surrounding,
            purpose: query.purpose(),
        })
    }

    fn bind(&mut self, editor: Option<EditorSession>) {
        if self.editor != editor {
            *self = Self {
                editor,
                ..Self::with_seat(self.seat)
            };
        }
    }

    fn current(&self, tree: &UiTree, root: NodeId) -> Option<NodeId> {
        let editor = self.editor?;
        (EditorSession::current(tree, root, self.seat) == Some(editor))
            .then_some(editor.target.node())
    }

    /// End proxy focus and clear pending composition state.
    pub fn blur(&mut self, tree: &mut UiTree, root: NodeId) {
        if let Some(id) = self.current(tree, root) {
            tree.with_input_origin(root, self.seat, |tree| tree.discard_text_preedit(root, id));
        }
        *self = Self::with_seat(self.seat);
    }

    /// Start composition for the focused editor if eligible.
    pub fn composition_start(&mut self, tree: &mut UiTree, root: NodeId) -> bool {
        let Some(id) = self.current(tree, root) else {
            return false;
        };
        self.enter_lock = None;
        self.held_enter = false;
        tree.with_input_origin(root, self.seat, |tree| tree.resume_text_ime(root, id));
        self.composition = tree.text_edit(id).map(|edit| edit.doc_revision());
        self.composition.is_some()
    }

    fn composing(&self, tree: &UiTree, root: NodeId) -> Option<NodeId> {
        let id = self.current(tree, root)?;
        (tree.text_edit(id)?.doc_revision() == self.composition?).then_some(id)
    }

    /// Replace the current browser preedit for the active editor.
    pub fn composition_update(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        text: &str,
        selection_utf16: Option<Utf16Range>,
    ) -> bool {
        let Some(id) = self.composing(tree, root) else {
            return false;
        };
        // An empty DOM update clears the mark while the browser still owns the session.
        // Avoid arming the native confirm-key handoff on this intermediate event.
        if text.is_empty() {
            let changed =
                tree.with_input_origin(root, self.seat, |tree| tree.discard_text_preedit(root, id));
            self.composition = tree.text_edit(id).map(|edit| edit.doc_revision());
            return changed;
        }
        let result = self.dispatch_key(
            tree,
            root,
            InputEvent::ImePreedit {
                text: text.into(),
                selection_utf16,
            },
        );
        self.composition = tree.text_edit(id).map(|edit| edit.doc_revision());
        result.consumed
    }

    /// Finish the active composition and reconcile its committed text.
    pub fn composition_end(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        text: &str,
        monotonic_ns: u64,
    ) -> bool {
        let id = self.composing(tree, root);
        self.composition = None;
        let Some(id) = id else {
            return false;
        };
        // DOM owns the terminating key. Settle the stamped range directly so the native
        // confirm-key handoff is never armed or cleared for a different seat.
        let stamp = tree.with_input_origin(root, self.seat, |tree| tree.capture_ime_commit(id));
        let consumed = if let Some(stamp) = stamp {
            tree.commit_ime_text(root, stamp, text, ChangeSource::Keyboard)
        } else if text.is_empty() {
            false
        } else {
            self.dispatch_key(tree, root, InputEvent::TextCommit(text.into()))
                .consumed
        };
        self.enter_lock = Some(monotonic_ns.saturating_add(COMPOSITION_TAIL_NS));
        consumed
    }

    pub(super) fn key_down(
        &mut self,
        stroke: KeyStroke,
        repeat: bool,
        dom_composing: bool,
        monotonic_ns: u64,
        shortcuts: ShortcutPlatform,
    ) -> BrowserKeyDown {
        if dom_composing || self.composition.is_some() {
            return BrowserKeyDown::BrowserDefault;
        }
        if matches!(stroke.key, KeyCode::Enter | KeyCode::NumpadEnter)
            && !stroke.modifiers.shortcut()
        {
            if self.held_enter
                || self
                    .enter_lock
                    .take()
                    .is_some_and(|until| monotonic_ns <= until)
            {
                self.held_enter = true;
                return BrowserKeyDown::PreventDefault;
            }
        } else {
            self.enter_lock = None;
        }
        let printable = matches!(
            &stroke.key,
            KeyCode::Character(_)
                | KeyCode::Space
                | KeyCode::Numpad0
                | KeyCode::Numpad1
                | KeyCode::Numpad2
                | KeyCode::Numpad3
                | KeyCode::Numpad4
                | KeyCode::Numpad5
                | KeyCode::Numpad6
                | KeyCode::Numpad7
                | KeyCode::Numpad8
                | KeyCode::Numpad9
                | KeyCode::NumpadAdd
                | KeyCode::NumpadSubtract
                | KeyCode::NumpadMultiply
                | KeyCode::NumpadDivide
                | KeyCode::NumpadDecimal
        );
        if self.editor.is_some() && printable && !stroke.modifiers.ctrl && !stroke.modifiers.meta
            || (*b"cxv")
                .into_iter()
                .any(|key| stroke.primary_letter_for(shortcuts, key))
        {
            return BrowserKeyDown::BrowserDefault;
        }
        BrowserKeyDown::Dispatch(InputEvent::KeyDown { stroke, repeat })
    }

    /// Returns true if the adapter also owns the release of a swallowed Enter.
    pub fn swallow_key_up(&mut self, key: &KeyCode) -> bool {
        matches!(key, KeyCode::Enter | KeyCode::NumpadEnter) && std::mem::take(&mut self.held_enter)
    }

    /// Accepts printable payloads from DOM input only. A cancelable `beforeinput` owns the
    /// mutation and prevents its corresponding `input`. Other mutations arrive via `input`.
    pub fn text_input(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        phase: BrowserInputPhase,
        edit: BrowserTextEdit<'_>,
        monotonic_ns: u64,
    ) -> BrowserTextResult {
        let Some(id) = self.current(tree, root) else {
            return BrowserTextResult::default();
        };
        if self.composition.is_some()
            || matches!(
                edit,
                BrowserTextEdit::Composition | BrowserTextEdit::Clipboard
            )
            || phase == (BrowserInputPhase::BeforeInput { cancelable: false })
        {
            return BrowserTextResult::default();
        }
        let prevent_default = matches!(phase, BrowserInputPhase::BeforeInput { cancelable: true });
        let key = |key| InputEvent::KeyDown {
            stroke: KeyStroke::logical(key, Default::default()),
            repeat: false,
        };
        let event = match edit {
            BrowserTextEdit::Insert(text) => {
                tree.with_input_origin(root, self.seat, |tree| tree.resume_text_ime(root, id));
                InputEvent::TextCommit(text.into())
            }
            BrowserTextEdit::DeleteBackward => key(KeyCode::Backspace),
            BrowserTextEdit::DeleteForward => key(KeyCode::Delete),
            BrowserTextEdit::LineBreak => {
                if self.held_enter
                    || self
                        .enter_lock
                        .take()
                        .is_some_and(|until| monotonic_ns <= until)
                {
                    return BrowserTextResult {
                        prevent_default,
                        consumed: true,
                    };
                }
                key(KeyCode::Enter)
            }
            BrowserTextEdit::Composition | BrowserTextEdit::Clipboard => {
                return BrowserTextResult::default();
            }
        };
        let consumed = self.dispatch_key(tree, root, event).consumed;
        BrowserTextResult {
            prevent_default,
            consumed,
        }
    }
}

fn surrounding_text(
    draft: &str,
    caret: usize,
    selection: std::ops::Range<usize>,
) -> SurroundingText {
    let mut left = draft[..caret].grapheme_indices(true).rev();
    let (mut start, left_count) = left
        .by_ref()
        .take(SURROUNDING_GRAPHEMES / 2)
        .fold((caret, 0), |(_, count), (index, _)| (index, count + 1));
    let (end, right_count) = draft[caret..]
        .graphemes(true)
        .take(SURROUNDING_GRAPHEMES - left_count)
        .fold((caret, 0), |(end, count), cluster| {
            (end + cluster.len(), count + 1)
        });
    if let Some((index, _)) = left
        .take(SURROUNDING_GRAPHEMES - left_count - right_count)
        .last()
    {
        start = index;
    }
    let relative = |byte: usize| draft[start..byte.clamp(start, end)].encode_utf16().count();
    SurroundingText {
        text: draft[start..end].to_owned(),
        document_start_utf16: draft[..start].encode_utf16().count(),
        selection_utf16: Utf16Range::new(relative(selection.start), relative(selection.end)),
        selection_backward: caret < selection.end,
    }
}
