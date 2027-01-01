//! PIN editor binding, slot projection, paste filtering and queued edit settlement.

use super::FormBehavior;
use super::spec::{CARET, COMPLETE, MAX_PIN_LENGTH, PIN_BULLET, SLOT};
use crate::controls::Behavior;
use crate::controls::ControlAdmission;
use crate::pending_intent::PendingIntent;
use crate::projector::Projection;
use crate::registry::INPUT;
use crate::runtime::input::RoutedInput;
use crate::runtime::{BaseRuntime, ControlEvent, ControlInput};
use crate::{
    ControlId, ControlProjector, ControlState, EditKey, EditOrigin, EditProposal, ValuePort,
};
use fret_core::behaviors::{InputRoutePolicy, Interaction};
use fret_core::input::{ClipboardRequest, InputContext, InputRoutingVerdict, InputSample};
use fret_core::semantics::SemanticsFlags;
use fret_core::text::{PinPattern, TextContent};
use fret_core::{
    ChangeReason, ChangeSource, CommitPolicy, EditPhase, FocusMode, InputEvent, InputResponse,
    KeyCode, NodeId, OccupantId, PseudoState as P, SeatId, UiTree,
};
use fret_data::{DataStore, UiValue};
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::borrow::Cow;
use std::fmt;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug, Default)]
pub(crate) struct PinInput {
    pub(super) length: usize,
    pub(super) pattern: PinPattern,
    pub(super) mask: bool,
    pub(super) editor: Option<PinEditor>,
    private_editor: bool,
    bound_secret_complete: Option<bool>,
    last_accepted: UiValue,
    queued: Option<PendingIntent<PinEdit>>,
}

struct PinEdit {
    text: SmolStr,
    source: ChangeSource,
    reason: ChangeReason,
}

impl fmt::Debug for PinEdit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("PinEdit").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PinEditor {
    pub(super) occupant: OccupantId,
    max_length: Option<usize>,
    added_secret: bool,
}

#[derive(Clone, Copy)]
pub(in crate::runtime) struct PinPasteSnapshot {
    editor: OccupantId,
    incarnation: u64,
    content_revision: u64,
    selection: [usize; 2],
    draft_len: usize,
}

impl fmt::Debug for PinPasteSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PinPasteSnapshot")
            .finish_non_exhaustive()
    }
}

impl PinInput {
    pub(super) fn is_private(&self, tree: &UiTree, control: &ControlState) -> bool {
        control.secret
            || self.private_editor
            || self.editor.is_some_and(|editor| {
                !editor.added_secret
                    && editor.occupant.is_live_in(tree)
                    && tree
                        .semantic_flags(editor.occupant.node())
                        .contains(SemanticsFlags::SECRET)
            })
    }

    fn max_length(&self) -> usize {
        self.editor
            .and_then(|editor| editor.max_length)
            .map_or(self.length, |maximum| maximum.min(self.length))
    }

    pub(super) fn accepts(&self, text: &str) -> bool {
        self.pattern.slots(text) <= self.max_length()
            && self
                .editor
                .and_then(|e| e.max_length)
                .is_none_or(|max| text.chars().count() <= max)
            && text.chars().all(|ch| self.pattern.accepts(ch))
    }

    pub(super) fn is_partial(&self, tree: &UiTree, control: &ControlState) -> bool {
        !self.is_private(tree, control)
            && self.input(tree).is_some()
            && control
                .logical_value()
                .as_str()
                .is_some_and(|text| !text.is_empty() && self.pattern.slots(text) < self.length)
    }

    fn normalized<'a>(&self, text: &'a str) -> Cow<'a, str> {
        self.pattern.normalized_with_budget(
            text,
            self.length,
            self.editor.and_then(|editor| editor.max_length),
        )
    }

    fn input(&self, tree: &UiTree) -> Option<NodeId> {
        let editor = self.editor?.occupant;
        editor.is_live_in(tree).then_some(editor.node())
    }

    fn input_projection(
        &self,
        writable: bool,
        local: bool,
        private: bool,
        invalid: bool,
        selected: bool,
    ) -> Projection {
        let mut projection = Projection::default();
        projection
            .pseudo
            .set(P::READ_ONLY, !(writable || self.private_editor && local));
        projection.pseudo.set(P::INVALID, invalid && !private);
        projection.pseudo.set(P::SELECTED, selected && !private);
        // Native accessibility edits need the PIN policy before Core limits the draft.
        projection.attr("data-pin-pattern", self.pattern.as_str());
        projection.attr(
            "data-pin-length",
            smol_str::format_smolstr!("{}", self.length),
        );
        projection
    }

    fn project_slots(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
        candidate: Option<&str>,
    ) {
        let private = self.is_private(tree, control);
        let input = self.input(tree);
        let invalid = control.issue().is_some()
            || input.is_some_and(|node| {
                tree.pseudo_state(node).contains(P::INVALID)
                    || tree.semantic_flags(node).contains(SemanticsFlags::INVALID)
            });
        let focus = input.is_some_and(|node| {
            tree.focused_seats().any(|(_, focused)| focused == node)
                && tree.window_has_focus(tree.interaction_root(node))
        });
        let edit = input
            .filter(|_| !private)
            .and_then(|node| tree.text_edit(node));
        // An authoritative editor update may still be staged for frame admission.
        // Derive slot text from that same value, keeping live marks on ordinary input.
        let candidate = candidate.filter(|text| edit.is_some_and(|edit| edit.draft() != *text));
        let text = candidate.unwrap_or_else(|| edit.map_or("", |edit| edit.draft()));
        let caret = edit.map_or(0, |edit| edit.caret());
        let caret = text.floor_char_boundary(caret.min(text.len()));
        let selection = if candidate.is_some() {
            caret..caret
        } else {
            edit.map_or(0..0, |edit| edit.selection())
        };
        let range_selected = focus && !selection.is_empty() && !private;
        let caret_slot = self
            .pattern
            .slots(&text[..caret])
            .min(self.length.saturating_sub(1));
        let mut chars = text
            .grapheme_indices(true)
            .take(self.length)
            .map(|(byte, g)| (byte, g.len()))
            .collect::<SmallVec<[_; MAX_PIN_LENGTH]>>()
            .into_iter();
        if let Some(input) = input {
            projector.project(
                tree,
                control.spec,
                input,
                Some(INPUT),
                self.input_projection(
                    control.writable(),
                    control.self_backed(),
                    private,
                    control.issue().is_some(),
                    range_selected,
                ),
            );
        }
        let mut visible_caret_slot = None;
        for (i, slot) in control
            .parts
            .iter()
            .filter(|part| part.owner.part == SLOT)
            .enumerate()
        {
            let node = slot.node;
            let in_range = i < self.length;
            let ch = in_range.then(|| chars.next()).flatten();
            let mut projection = Projection::default();
            projection.semantics.inert = true;
            projection.pseudo.set(P::INVALID, invalid && !private);
            if in_range && !private {
                let active_caret_slot = focus && selection.is_empty() && i == caret_slot;
                let show_caret = active_caret_slot && ch.is_none();
                if show_caret {
                    visible_caret_slot = Some(node);
                }
                let selected = ch
                    .as_ref()
                    .is_some_and(|(byte, _)| selection.contains(byte));
                projection.pseudo.set(P::SELECTED, focus && selected);
                projection.attr("data-filled", bool_attr(ch.is_some()));
                projection.attr(
                    "data-active",
                    bool_attr(active_caret_slot || focus && selected),
                );
                projection.attr("data-caret", bool_attr(show_caret));
            }
            projector.project(tree, control.spec, node, Some(SLOT), projection);
            if let Some(target) = pin_slot_text(tree, node, input) {
                let value = match ch {
                    _ if private && in_range => PIN_BULLET,
                    Some(_) if self.mask => PIN_BULLET,
                    Some((start, len)) => {
                        let Some(edit) = input.and_then(|id| tree.text_edit(id)) else {
                            continue;
                        };
                        let value = &candidate.unwrap_or_else(|| edit.draft())[start..start + len];
                        if matches!(tree.text_content(target), Some(TextContent::Plain(old)) if old == value)
                        {
                            continue;
                        }
                        let value = SmolStr::new(value);
                        set_pin_text(tree, target, &value);
                        continue;
                    }
                    _ => "",
                };
                set_pin_text(tree, target, value);
            }
        }
        for caret in control.parts.iter().filter(|part| part.owner.part == CARET) {
            let mut projection = Projection::default();
            projection.semantics.inert = true;
            projection.pseudo.set(P::INVALID, invalid && !private);
            let visible = visible_caret_slot.is_some_and(|slot| {
                std::iter::successors(tree.parent(caret.node), |&id| tree.parent(id))
                    .take_while(|&id| id != control.root)
                    .any(|id| id == slot)
            });
            projection.attr("data-active", bool_attr(visible));
            projector.project(tree, control.spec, caret.node, Some(CARET), projection);
        }
    }

    // A native host may have already applied a paste through Core before Base sees it.
    fn filter_pasted_editor(
        &self,
        tree: &mut UiTree,
        paste: PinPasteSnapshot,
        previous: Option<&str>,
    ) {
        let node = paste.editor.node();
        let Some(edit) = tree.text_edit(node).filter(|edit| {
            self.input(tree) == Some(node)
                && paste.editor.is_live_in(tree)
                && edit.editor_incarnation() == paste.incarnation
                && Some(edit.content_revision()) == paste.content_revision.checked_add(1)
                && !tree.text_commit_is_ime(node)
        }) else {
            return;
        };
        let draft = edit.draft();
        if self.accepts(draft) {
            return;
        }
        let [anchor, caret] = paste.selection;
        let start = anchor.min(caret);
        let suffix_len = paste.draft_len - anchor.max(caret);
        let Some((prefix_and_paste, suffix)) = draft
            .len()
            .checked_sub(suffix_len)
            .and_then(|end| draft.split_at_checked(end))
        else {
            return;
        };
        let Some((prefix, inserted)) = prefix_and_paste.split_at_checked(start) else {
            return;
        };
        let mut filtered = fret_core::runtime::SecretScratch::with_capacity(inserted.len());
        push_filtered_limited(&mut filtered, self.pattern, inserted, self.length);
        let replace_all = self.pattern.slots(&filtered) == self.length;
        let (prefix, suffix) = if replace_all {
            ("", "")
        } else {
            (prefix, suffix)
        };
        let retained = self.pattern.slots(prefix) + self.pattern.slots(suffix);
        let mut replacement = fret_core::runtime::SecretScratch::with_capacity(inserted.len());
        push_filtered_limited(
            &mut replacement,
            self.pattern,
            inserted,
            self.max_length().saturating_sub(retained),
        );
        if replacement.is_empty()
            && let Some(previous) = previous.filter(|previous| {
                previous.len() == paste.draft_len
                    && previous.starts_with(prefix)
                    && previous.ends_with(suffix)
            })
        {
            let selection = paste
                .selection
                .map(|byte| previous[..byte].encode_utf16().count());
            set_pin_editor_text(tree, node, previous);
            let _ = tree.set_text_selection_utf16(node, selection);
            return;
        }
        let caret = prefix.encode_utf16().count() + replacement.encode_utf16().count();
        let mut text = fret_core::runtime::SecretScratch::with_capacity(
            prefix.len() + replacement.len() + suffix.len(),
        );
        text.push_str(prefix);
        text.push_str(&replacement);
        text.push_str(suffix);
        set_pin_editor_text(tree, node, &text);
        let _ = tree.set_text_selection_utf16(node, [caret; 2]);
    }

    // Native semantic edits and PRIMARY paste can also bypass the keyboard dispatcher.
    pub(super) fn filter_editor(&self, tree: &mut UiTree, node: NodeId) {
        let Some(edit) = tree.text_edit(node) else {
            return;
        };
        let draft = edit.draft();
        if self.accepts(draft) && draft.chars().all(|ch| PinPattern::normalize(ch) == ch) {
            return;
        }
        let mut text = fret_core::runtime::SecretScratch::with_capacity(draft.len());
        push_filtered_limited(&mut text, self.pattern, draft, self.max_length());
        if text.as_str() == draft {
            return;
        }
        let caret = edit.caret();
        let selection = edit.selection();
        let anchor = if selection.start == caret {
            selection.end
        } else {
            selection.start
        };
        let offset = |byte| {
            let mut prefix = fret_core::runtime::SecretScratch::with_capacity(byte);
            push_filtered_limited(&mut prefix, self.pattern, &draft[..byte], self.max_length());
            prefix.encode_utf16().count()
        };
        let selection = [offset(anchor), offset(caret)];
        set_pin_editor_text(tree, node, &text);
        let _ = tree.set_text_selection_utf16(node, selection);
    }
}

fn push_filtered_limited(
    out: &mut fret_core::runtime::SecretScratch,
    pattern: PinPattern,
    text: &str,
    maximum: usize,
) {
    if matches!(pattern, PinPattern::Any) {
        for slot in text
            .graphemes(true)
            .filter(|g| g.chars().all(|ch| pattern.accepts(ch)))
            .take(maximum)
        {
            for ch in slot.chars() {
                out.push(PinPattern::normalize(ch));
            }
        }
        return;
    }
    for ch in text
        .chars()
        .map(PinPattern::normalize)
        .filter(|&ch| pattern.accepts(ch))
        .take(maximum)
    {
        out.push(ch);
    }
}

fn set_pin_editor_text(tree: &mut UiTree, node: NodeId, value: &str) {
    let _ = tree.set_text_authoritative_str(node, value);
}

fn set_pin_text(tree: &mut UiTree, node: NodeId, value: &str) {
    let current = tree
        .text_edit(node)
        .map(fret_core::text::TextEditState::draft)
        .or_else(|| match tree.text_content(node) {
            Some(TextContent::Plain(current)) => Some(current),
            _ => None,
        });
    if current.is_some_and(|current| current != value) {
        set_pin_editor_text(tree, node, value);
    }
}

fn pin_slot_text(tree: &UiTree, slot: NodeId, input: Option<NodeId>) -> Option<NodeId> {
    let mut pending: SmallVec<[NodeId; 8]> = smallvec::smallvec![slot];
    while let Some(node) = pending.pop() {
        if Some(node) == input {
            continue;
        }
        if matches!(tree.text_content(node), Some(TextContent::Plain(_)))
            && tree
                .text_edit(node)
                .and_then(|edit| edit.config())
                .is_none()
        {
            return Some(node);
        }
        pending.extend(tree.children(node).iter().rev().copied());
    }
    None
}

fn bool_attr(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

fn set_pin_secret(tree: &mut UiTree, input: NodeId, secret: bool) {
    if tree
        .authored_semantics(input)
        .is_some_and(|semantics| semantics.flags.contains(SemanticsFlags::SECRET))
        == secret
    {
        return;
    }
    let mut semantics = tree.authored_semantics(input).cloned().unwrap_or_default();
    semantics.flags.set(SemanticsFlags::SECRET, secret);
    if let Ok(mut node) = tree.node_mut(input) {
        let _ = node.set_semantics((semantics != Default::default()).then_some(semantics));
    }
}

pub(super) fn restore_pin_editor(tree: &mut UiTree, editor: PinEditor) {
    if editor.added_secret {
        set_pin_secret(tree, editor.occupant.node(), false);
    }
}

impl BaseRuntime {
    pub(super) fn configure_pin_input(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        mount: &fret_data::runtime::MountedBundle,
        id: ControlId,
    ) -> bool {
        let control = &mut self.controls[id];
        let root = control.root;
        let input = control.part(INPUT);
        let initialized = control.initialized;
        let Behavior::Form(behavior) = &mut control.behavior else {
            return false;
        };
        let FormBehavior::PinInput(pin) = behavior.as_mut() else {
            return false;
        };
        let bound = input.and_then(|node| {
            let occupant = tree.occupant_id(node)?;
            let config = tree.text_edit(node)?.config()?;
            Some((occupant, config))
        });
        let previous = pin.editor.take();
        let changed = previous.map(|editor| editor.occupant) != bound.map(|(occupant, _)| occupant);
        if changed && let Some(editor) = previous.filter(|editor| editor.occupant.is_live_in(tree))
        {
            restore_pin_editor(tree, editor);
        }
        pin.private_editor = tree.semantic_flags(root).contains(SemanticsFlags::SECRET);
        if let Some((occupant, config)) = bound {
            let input = occupant.node();
            let previous = previous.filter(|editor| editor.occupant == occupant);
            let authored_secret = mount
                .active_prop(store, input, "secret")
                .and_then(|value| value.as_bool());
            pin.private_editor |= tree
                .parent(input)
                .is_some_and(|node| tree.semantic_flags(node).contains(SemanticsFlags::SECRET))
                || authored_secret.unwrap_or_else(|| {
                    !previous.is_some_and(|editor| editor.added_secret)
                        && tree.semantic_flags(input).contains(SemanticsFlags::SECRET)
                });
            if changed || !initialized {
                pin.bound_secret_complete = (pin.private_editor
                    && mount.write_binding(input, "value").is_some())
                .then(|| {
                    tree.text_edit(input)
                        .is_some_and(|edit| pin.pattern.slots(edit.draft()) == pin.length)
                });
            }
            pin.editor = Some(PinEditor {
                occupant,
                max_length: config.max_length,
                added_secret: previous.is_some_and(|editor| editor.added_secret)
                    && authored_secret != Some(true),
            });
            if pin.private_editor
                && (changed || !initialized)
                && !mount.has_authored_prop(store, input, "value")
                && mount.write_binding(input, "value").is_none()
                && let Some(value) = mount
                    .active_prop(store, root, "value")
                    .or_else(|| mount.active_prop(store, root, "default-value"))
                && let Some(value) = value.as_str()
            {
                // Establish privacy before projecting the authorized initial PIN.
                if !tree.secret_text(input) {
                    set_pin_secret(tree, input, true);
                }
                set_pin_text(tree, input, &pin.normalized(value));
            }
        }
        changed
    }

    pub(super) fn pin_input(&self, id: ControlId) -> Option<&PinInput> {
        let Behavior::Form(behavior) = &self.controls.get(id)?.behavior else {
            return None;
        };
        let FormBehavior::PinInput(pin) = behavior.as_ref() else {
            return None;
        };
        Some(pin)
    }

    pub(in crate::runtime) fn pin_input_has_private_editor(&self, id: ControlId) -> bool {
        self.pin_input(id).is_some_and(|pin| pin.private_editor)
    }

    pub(in crate::runtime) fn normalize_pin_input_value(
        &self,
        id: ControlId,
        value: UiValue,
    ) -> UiValue {
        if let Some(pin) = self.pin_input(id)
            && let Some(text) = value.as_str()
            && !pin.accepts(text)
        {
            return UiValue::from(pin.normalized(text).as_ref());
        }
        value
    }

    pub(in crate::runtime) fn normalize_edited_pin_input(&mut self, id: ControlId) {
        let Some(pin) = self.pin_input(id) else {
            return;
        };
        let control = &self.controls[id];
        if control.secret || !control.local_edited || !control.self_backed() {
            return;
        }
        let Some(text) = control
            .accepted_value()
            .as_str()
            .filter(|text| !pin.accepts(text))
        else {
            return;
        };
        let value = UiValue::from(pin.normalized(text).as_ref());
        self.publish_value(
            id,
            value,
            control.revision().wrapping_add(1),
            ChangeSource::Programmatic,
        );
    }

    pub(in crate::runtime) fn pin_input_is_complete(&self, id: ControlId) -> bool {
        self.pin_input(id).is_some_and(|pin| {
            !self.controls[id].secret
                && !pin.private_editor
                && self.controls[id]
                    .accepted_value()
                    .as_str()
                    .is_some_and(|value| {
                        pin.pattern.slots(value) == pin.length
                            && value.chars().all(|ch| pin.pattern.accepts(ch))
                    })
        })
    }

    pub(in crate::runtime) fn emit_pin_input_complete(
        &self,
        tree: &mut UiTree,
        key: EditKey,
        source: ChangeSource,
    ) {
        if !self.pin_input_is_complete(key.control()) {
            return;
        }
        let control = &self.controls[key.control()];
        if self
            .pin_input(key.control())
            .is_some_and(|pin| pin.is_private(tree, control))
        {
            return;
        }
        self.emit_control_action(
            tree,
            key.control(),
            EditOrigin {
                target: control.root,
                surface: tree.interaction_root(control.root),
                seat: key.seat(),
                source,
            },
            COMPLETE,
            Some(control.accepted_value().clone()),
        );
    }

    pub(in crate::runtime) fn pin_input_at(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<ControlId> {
        let owner = self.part_owner(node)?;
        (owner.part == INPUT && self.pin_input(owner.control)?.input(tree) == Some(node))
            .then_some(owner.control)
    }

    pub(super) fn sync_pin_input(&mut self, tree: &mut UiTree, id: ControlId) {
        let control = &mut self.controls[id];
        let accepted = control.accepted_value().clone();
        let value = control.logical_value().clone();
        let writable = control.writable();
        let private = control.secret;
        let local = control.self_backed();
        let invalid = control.issue().is_some();
        let key = control.edit_key();
        let Behavior::Form(behavior) = &mut control.behavior else {
            return;
        };
        let FormBehavior::PinInput(pin) = behavior.as_mut() else {
            return;
        };
        pin.queued.take_if(|queued| {
            !key.is_some_and(|key| queued.matches_key(&key)) || !queued.is_live(tree)
        });
        let Some(projector) = &self.projector else {
            return;
        };
        let root = control.root;
        tree.set_control_focus_mode(root, Some(FocusMode::None));
        projector.project(tree, control.spec, root, None, Projection::default());
        let mut candidate = None;
        if let Some(editor) = pin
            .editor
            .as_mut()
            .filter(|editor| editor.occupant.is_live_in(tree))
        {
            let input = editor.occupant.node();
            let mask = pin.mask || private;
            if mask && !tree.semantic_flags(input).contains(SemanticsFlags::SECRET) {
                set_pin_secret(tree, input, true);
                editor.added_secret = true;
            } else if !mask && std::mem::take(&mut editor.added_secret) {
                set_pin_secret(tree, input, false);
            }
            tree.set_control_focus_mode(input, Some(FocusMode::All));
            let projection = pin.input_projection(writable, local, private, invalid, false);
            projector.project(tree, control.spec, input, Some(INPUT), projection);
            if !pin.private_editor && pin.queued.is_none() {
                let composing = tree.text_commit_is_ime(input);
                let text = pin.normalized(value.as_str().unwrap_or_default());
                if composing && pin.last_accepted != accepted {
                    let _ = tree.set_text_authoritative(input, text.as_ref());
                    candidate = Some(text);
                } else if !composing {
                    set_pin_text(tree, input, &text);
                    candidate = Some(text);
                }
            }
            if tree.focused() == Some(input)
                && tree.window_has_focus(tree.interaction_root(input))
                && !tree.is_text_editing(input)
                && (writable || pin.private_editor && local)
            {
                tree.set_text_editing(input, true);
            }
        }
        pin.last_accepted = accepted;
        let control = &self.controls[id];
        if let Some(pin) = self.pin_input(id) {
            pin.project_slots(projector, tree, control, candidate.as_deref());
        }
    }

    pub(in crate::runtime) fn capture_pin_paste(
        &self,
        tree: &UiTree,
        event: &InputEvent,
        focus: Option<NodeId>,
    ) -> Option<PinPasteSnapshot> {
        if !matches!(event, InputEvent::KeyDown { stroke, repeat: false }
            if stroke.primary_letter_for(tree.shortcut_platform(), b'v'))
        {
            return None;
        }
        let node = focus?;
        let id = self.pin_input_at(tree, node)?;
        let editor = self.pin_input(id)?.editor?.occupant;
        let edit = tree.text_edit(node)?;
        if !edit.is_editing() || tree.marked_range_utf16(node).is_some() {
            return None;
        }
        let caret = edit.caret();
        let selection = edit.selection();
        let anchor = if caret == selection.start {
            selection.end
        } else {
            selection.start
        };
        Some(PinPasteSnapshot {
            editor,
            incarnation: edit.editor_incarnation(),
            content_revision: edit.content_revision(),
            selection: [anchor, caret],
            draft_len: edit.draft().len(),
        })
    }

    pub(in crate::runtime) fn filter_pin_input_sample(
        &self,
        tree: &mut UiTree,
        context: InputContext<'_>,
        sample: &mut InputSample,
    ) -> Option<InputResponse> {
        let InputContext {
            surface,
            seat,
            device,
            ..
        } = context;
        let InputEvent::TextCommit(text) = &mut sample.event else {
            return None;
        };
        let node = tree.focused_for_seat(seat)?;
        let pin = self.pin_input(self.pin_input_at(tree, node)?)?;
        if !tree.is_text_editing(node)
            || !tree.window_has_focus(surface)
            || tree.input_route_policy_for_seat(surface, seat, node) == InputRoutePolicy::EngineOnly
            || !ControlAdmission::Routed(surface, seat).allows(tree, node, Interaction::Edit)
        {
            return None;
        }
        if text.is_empty() {
            return None;
        }
        let edit = tree.text_edit(node)?;
        let (filtered, selection) =
            pin.pattern
                .replacement(pin.length, edit, text, !tree.text_commit_is_ime(node));
        if let Some(selection) = selection {
            let _ = tree.set_text_selection_utf16(node, selection);
        }
        if !filtered.is_empty() {
            if filtered != text.as_str() {
                *text = SmolStr::new(filtered.as_ref());
            }
            return None;
        }
        if tree.text_commit_is_ime(node) {
            *text = SmolStr::default();
            return None;
        }
        tree.cancel_key_chord_for_seat(surface, seat);
        Some(InputResponse::default().with(|response| {
            response.target = Some(node);
            response.consumed = true;
            response.ime_owned = true;
            response.seat = seat;
            response.pointer_device = device;
            response.verdict = InputRoutingVerdict::ControlDefault;
        }))
    }

    /// Applies a keyboard clipboard request before [`Self::route_host_input`].
    /// Pass the original clipboard text so a PIN can filter it before Core
    /// applies the editor's length limit and records the edit in its undo history.
    /// A PIN paste with no matching characters leaves the editor unchanged.
    #[must_use]
    pub fn apply_clipboard_paste(
        &self,
        tree: &mut UiTree,
        request: ClipboardRequest,
        text: &str,
    ) -> bool {
        let target = request.target();
        let Some((pin, edit)) = self
            .pin_input_at(tree, target)
            .and_then(|id| self.pin_input(id))
            .zip(tree.text_edit(target))
        else {
            return tree.apply_clipboard_paste(request, text);
        };
        let (text, replacement) = pin.pattern.replacement(pin.length, edit, text, false);
        if text.is_empty() {
            return false;
        }
        if let Some([start, end]) = replacement {
            return tree.apply_clipboard_paste_in_range(
                request,
                fret_core::Utf16Range::new(start, end),
                &text,
            );
        }
        tree.apply_clipboard_paste(request, &text)
    }

    pub(in crate::runtime) fn project_focused_pin_slots(
        &self,
        tree: &mut UiTree,
        seat: SeatId,
        before: Option<NodeId>,
    ) {
        let focused = tree.focused_for_seat(seat);
        self.project_pin_slots_at(tree, before);
        if focused != before {
            self.project_pin_slots_at(tree, focused);
        }
    }

    pub(super) fn project_pin_slots_at(&self, tree: &mut UiTree, node: Option<NodeId>) {
        if let Some(projector) = &self.projector
            && let Some(id) = node.and_then(|node| self.pin_input_at(tree, node))
            && let Some(pin) = self.pin_input(id)
        {
            pin.project_slots(projector, tree, &self.controls[id], None);
        }
    }

    pub(super) fn commit_pin_text(
        &mut self,
        input: &mut RoutedInput<'_>,
        id: ControlId,
        node: NodeId,
        paste: Option<PinPasteSnapshot>,
    ) -> bool {
        let source = input.source();
        let tree = &mut *input.tree;
        if tree.text_commit_is_ime(node) {
            return false;
        }
        let control = &self.controls[id];
        let Some(pin) = self.pin_input(id) else {
            return false;
        };
        let private = pin.is_private(tree, control);
        if let Some(paste) = paste.filter(|_| input.target == Some(node)) {
            let previous = if private {
                None
            } else {
                pin.queued
                    .as_ref()
                    .map(|queued| queued.payload.text.as_str())
                    .or_else(|| control.logical_value().as_str())
            };
            pin.filter_pasted_editor(tree, paste, previous);
        }
        if private {
            pin.filter_editor(tree, node);
            if let Some(was_complete) = pin.bound_secret_complete
                && matches!(
                    input.event,
                    InputEvent::TextCommit(_) | InputEvent::KeyDown { .. }
                )
                && input.store.commit_secret_editor(tree, node).is_some()
            {
                let complete = tree
                    .text_edit(node)
                    .is_some_and(|edit| pin.pattern.slots(edit.draft()) == pin.length);
                let root = control.root;
                if complete != was_complete
                    && let Behavior::Form(behavior) = &mut self.controls[id].behavior
                    && let FormBehavior::PinInput(pin) = behavior.as_mut()
                {
                    pin.bound_secret_complete = Some(complete);
                    if complete {
                        self.emit_control_action(
                            tree,
                            id,
                            EditOrigin {
                                target: root,
                                surface: input.surface,
                                seat: input.seat,
                                source,
                            },
                            COMPLETE,
                            None,
                        );
                    }
                }
            }
            return false;
        }
        let editing = tree.is_text_editing(node);
        let blurred = tree.focused_for_seat(input.seat) != Some(node);
        let confirm = !input.composing
            && matches!(input.event, InputEvent::KeyDown { stroke, repeat: false }
            if matches!(stroke.key, KeyCode::Enter | KeyCode::NumpadEnter) && !stroke.modifiers.shortcut());
        let escape = !input.composing
            && (matches!(input.event, InputEvent::Cancel { .. })
                || matches!(input.event, InputEvent::KeyDown { stroke, repeat: false }
                if stroke.key == KeyCode::Escape && !stroke.modifiers.shortcut()));
        let policy = match control.port {
            ValuePort::TwoWay { write, .. } => write.commit,
            _ => CommitPolicy::Change,
        };
        if escape && !editing || blurred && policy == CommitPolicy::Enter {
            let pending = control.edit_key().is_some();
            let restore = tree
                .text_edit(node)
                .is_some_and(|edit| control.accepted_value().as_str() != Some(edit.draft()));
            self.cancel_edit(
                tree,
                id,
                false,
                if escape {
                    ChangeReason::Escape
                } else {
                    ChangeReason::Blur
                },
            );
            self.project(tree, id);
            return escape && (pending || restore);
        }
        let mut channel = control.text_channel(input.store);
        if !channel.writable() {
            return false;
        }
        pin.filter_editor(tree, node);
        if control.waiting_for_receipt() {
            self.queue_pin_edit(
                tree,
                id,
                EditOrigin {
                    target: node,
                    surface: input.surface,
                    seat: input.seat,
                    source,
                },
                if input.ime_commit {
                    ChangeReason::ImeCommit
                } else {
                    ChangeReason::Typing
                },
            );
            self.sync_pin_input(tree, id);
            return confirm;
        }
        let Some(edit) = tree.text_edit(node) else {
            return false;
        };
        let draft = edit.draft();
        let pending = control.edit_key().is_some();
        let changed = channel.propose(draft).is_some();
        let submit = match policy {
            CommitPolicy::Change => changed || confirm,
            CommitPolicy::Blur => blurred,
            CommitPolicy::Enter => confirm,
            CommitPolicy::Session => confirm || blurred,
        };
        if changed || pending && submit {
            let value = UiValue::from(draft);
            self.handle_with_reason(
                tree,
                input.store,
                input.surface,
                ControlInput::new(
                    node,
                    source,
                    input.seat,
                    if submit {
                        ControlEvent::Commit(value)
                    } else {
                        ControlEvent::Preview(value)
                    },
                ),
                if blurred {
                    ChangeReason::Blur
                } else if input.ime_commit {
                    ChangeReason::ImeCommit
                } else {
                    ChangeReason::Typing
                },
            );
        }
        if confirm && !editing && !blurred && !self.controls[id].waiting_for_receipt() {
            tree.set_text_editing(node, true);
        }
        confirm && (changed || pending)
    }

    pub(super) fn queue_pin_edit(
        &mut self,
        tree: &UiTree,
        id: ControlId,
        origin: EditOrigin,
        reason: ChangeReason,
    ) {
        let control = &mut self.controls[id];
        let Some(key) = control
            .edit_key()
            .filter(|key| key.seat() == origin.seat && control.waiting_for_receipt())
        else {
            return;
        };
        let Some(edit) = tree.text_edit(origin.target) else {
            return;
        };
        let changed = control.draft_value().and_then(UiValue::as_str) != Some(edit.draft());
        let Behavior::Form(behavior) = &mut control.behavior else {
            return;
        };
        let FormBehavior::PinInput(pin) = behavior.as_mut() else {
            return;
        };
        pin.queued = changed
            .then(|| {
                let owner = tree.occupant_id(origin.surface)?;
                let editor = pin.editor?.occupant;
                Some(PendingIntent::from_occupants(
                    key,
                    owner,
                    editor,
                    tree.seat_stamp(key.seat()),
                    PinEdit {
                        text: edit.draft().into(),
                        source: origin.source,
                        reason,
                    },
                ))
            })
            .flatten();
    }

    pub(in crate::runtime) fn resume_pin_edit(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        key: EditKey,
    ) {
        let private = self
            .pin_input(key.control())
            .is_none_or(|pin| pin.is_private(tree, &self.controls[key.control()]));
        let control = &mut self.controls[key.control()];
        let Behavior::Form(behavior) = &mut control.behavior else {
            return;
        };
        let FormBehavior::PinInput(pin) = behavior.as_mut() else {
            return;
        };
        let Some(queued) = pin.queued.take_if(|queued| queued.matches_key(&key)) else {
            return;
        };
        if !queued.is_live(tree)
            || pin.input(tree) != Some(queued.target.node())
            || private
            || control.accepted_value().as_str() == Some(queued.payload.text.as_str())
        {
            return;
        }
        if self.controls[key.control()].edit_key() == Some(key) {
            self.cancel_edit(tree, key.control(), false, queued.payload.reason);
        }
        self.commit_atomic_edit(
            tree,
            store,
            key.control(),
            EditOrigin {
                target: queued.target.node(),
                surface: queued.surface.node(),
                seat: key.seat(),
                source: queued.payload.source,
            },
            EditProposal::absolute(
                UiValue::from(queued.payload.text.as_str()),
                EditPhase::Commit,
                queued.payload.reason,
            ),
        );
    }
}
