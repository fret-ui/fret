use crate::tree::NodeCapabilities as Caps;
use std::{iter, ops::Range, sync::OnceLock};

use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use super::{SessionInputStamp, edit::adjacent_boundary, grapheme_floor};
use crate::{
    DirtyFlags, NodeId, OccupantEpoch, OccupantId, SeatId, UiTree, semantics::SemanticsFlags,
};

/// A grapheme boundary in a selectable plain or rich text leaf.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocumentTextPoint {
    pub(crate) node: NodeId,
    pub(crate) offset: usize,
}

impl DocumentTextPoint {
    /// Creates a document text boundary at a UTF-8 byte offset within `node`.
    pub const fn new(node: NodeId, offset: usize) -> Self {
        Self { node, offset }
    }

    /// Returns the text leaf containing this boundary.
    pub const fn node(self) -> NodeId {
        self.node
    }

    /// Returns the UTF-8 byte offset within [`Self::node`].
    pub const fn offset(self) -> usize {
        self.offset
    }
}

/// A directional selection within one read-only document scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocumentSelection {
    scope: OccupantId,
    anchor: DocumentTextPoint,
    focus: DocumentTextPoint,
    epochs: [OccupantEpoch; 2],
}

impl DocumentSelection {
    /// Returns the root of the document scope.
    pub fn scope(self) -> NodeId {
        self.scope.node
    }

    /// Returns the fixed endpoint.
    pub fn anchor(self) -> DocumentTextPoint {
        self.anchor
    }

    /// Returns the moving endpoint.
    pub fn focus(self) -> DocumentTextPoint {
        self.focus
    }

    /// Reports whether the endpoints identify the same boundary.
    pub fn is_collapsed(self) -> bool {
        self.anchor == self.focus
    }

    /// Returns start and end in current depth-first tree order. Retired or
    /// ineligible endpoints and stale byte boundaries yield `None`.
    pub fn ordered_endpoints(
        self,
        tree: &UiTree,
    ) -> Option<(DocumentTextPoint, DocumentTextPoint)> {
        if !self.scope.is_live_in(tree) {
            return None;
        }
        for (point, epoch) in [self.anchor, self.focus].into_iter().zip(self.epochs) {
            if tree.occupant_epoch(point.node) != Some(epoch)
                || tree.document_scope_for(point.node) != Some(self.scope())
                || grapheme_floor(tree.text_content(point.node)?.as_str(), point.offset)
                    != point.offset
            {
                return None;
            }
        }
        let forward = if self.anchor.node == self.focus.node {
            self.anchor.offset <= self.focus.offset
        } else {
            tree.document_precedes(self.scope(), self.anchor.node, self.focus.node)?
        };
        Some(if forward {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        })
    }
}

#[derive(Debug)]
struct SelectedLeaf {
    bytes: Range<usize>,
    epoch: OccupantEpoch,
    revision: u64,
}

// Index slices for paint and only assemble text on demand for the borrowed clipboard API.
#[derive(Debug, Default)]
struct DocumentSpan {
    order: Vec<NodeId>,
    leaves: FxHashMap<NodeId, SelectedLeaf>,
    clipboard: OnceLock<String>,
}

#[derive(Debug)]
pub(crate) struct ActiveDocument {
    input: SessionInputStamp,
    selection: DocumentSelection,
    span: DocumentSpan,
}

impl ActiveDocument {
    pub(crate) fn leaves(&self) -> &[NodeId] {
        &self.span.order
    }
}

impl UiTree {
    /// Enables or disables selection across selectable descendants. Nested scopes
    /// are independent. Returns whether the setting changed.
    pub fn set_text_selection_scope(&mut self, id: NodeId, enabled: bool) -> bool {
        if self.kind(id).is_none() || self.is_text_selection_scope(id) == enabled {
            return false;
        }
        self.clear_document_selections_in(id);
        if enabled {
            self.note(id, Caps::TEXT);
            self.text_selection_scopes.insert(id);
        } else {
            self.text_selection_scopes.remove(&id);
        }
        true
    }

    /// Reports whether the node establishes a document selection scope.
    pub fn is_text_selection_scope(&self, id: NodeId) -> bool {
        self.text_selection_scopes.contains(&id)
    }

    pub(super) fn document_scope_for(&self, id: NodeId) -> Option<NodeId> {
        if self.text_selection_scopes.is_empty()
            || !self.is_text_selectable(id)
            || self.is_text_selection_scope(id)
            || self.is_text_input(id)
            || !self.is_painted(id)
            || self
                .semantic_flags(id)
                .intersects(SemanticsFlags::SECRET | SemanticsFlags::HIDDEN)
        {
            return None;
        }
        self.current_text_edit(id)
            .filter(|edit| !edit.is_editing())?;
        self.text_content(id)?;
        let mut scope = None;
        for parent in iter::successors(self.parent(id), |&node| self.parent(node)) {
            if self.is_text_input(parent)
                || self.is_text_editing(parent)
                || !self.eligibility(parent).is_painted()
            {
                return None;
            }
            if scope.is_none() && self.is_text_selection_scope(parent) {
                scope = Some(parent);
            }
        }
        scope
    }

    fn document_leaves(&self, scope: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut stack: SmallVec<[std::slice::Iter<'_, NodeId>; 16]> =
            smallvec::smallvec![self.children(scope).iter()];
        iter::from_fn(move || {
            loop {
                let Some(&id) = stack.last_mut()?.next() else {
                    stack.pop();
                    continue;
                };
                if self.is_text_selection_scope(id)
                    || self.is_text_input(id)
                    || self.is_text_editing(id)
                    || self
                        .eligibility(id)
                        .presentation_flags()
                        .intersects(SemanticsFlags::SECRET | SemanticsFlags::HIDDEN)
                {
                    continue;
                }
                if !self.children(id).is_empty() {
                    stack.push(self.children(id).iter());
                }
                if self.document_scope_for(id) == Some(scope) {
                    return Some(id);
                }
            }
        })
    }

    pub(super) fn document_precedes(&self, scope: NodeId, a: NodeId, b: NodeId) -> Option<bool> {
        self.document_leaves(scope)
            .find(|&id| id == a || id == b)
            .map(|first| first == a)
    }

    fn active_document(&self, seat: SeatId) -> Option<&ActiveDocument> {
        let active = self
            .document_selections
            .iter()
            .find(|active| active.input.seat.seat == seat)?;
        let input = active.input;
        let root = input.surface.node;
        let owner = input.occupant.node;
        (self.text_input_stamp(root, seat, owner) == Some(input)
            && self.visible_text_seat(root, owner) == Some(seat)
            && active.selection.scope.is_live_in(self))
        .then_some(active)
    }

    /// Returns the primary seat's selection in this scope, including single-leaf spans.
    pub fn document_selection(&self, scope: NodeId) -> Option<DocumentSelection> {
        self.document_selection_for_seat(SeatId::PRIMARY)
            .filter(|s| s.scope() == scope)
    }

    /// Returns the seat's current document selection, if any.
    pub fn document_selection_for_seat(&self, seat: SeatId) -> Option<DocumentSelection> {
        if let Some(active) = self.active_document(seat) {
            return Some(active.selection);
        }
        let node = self.focused_for_seat(seat)?;
        let scope = self.document_scope_for(node)?;
        let edit = self.current_text_edit(node)?;
        if edit.selection().is_empty()
            || self.visible_text_seat(self.focus_surface(seat)?, node) != Some(seat)
        {
            return None;
        }
        let [anchor, focus] = edit.visual_selection().map(|caret| DocumentTextPoint {
            node,
            offset: caret.byte,
        });
        Some(DocumentSelection {
            scope: self.occupant_id(scope)?,
            anchor,
            focus,
            epochs: [self.occupant_epoch(node)?; 2],
        })
    }

    /// Returns the ordered UTF-8 byte range selected in this document leaf.
    pub fn document_selected_byte_range(&self, id: NodeId) -> Option<Range<usize>> {
        if self.text_selection_scopes.is_empty() {
            return None;
        }
        for active in &self.document_selections {
            if let Some(leaf) = active.span.leaves.get(&id)
                && self.active_document(active.input.seat.seat).is_some()
                && self.document_leaf_is_current(active.selection.scope(), id, leaf)
            {
                return Some(leaf.bytes.clone());
            }
        }
        let range = self.text_edit(id)?.selection();
        (!range.is_empty()
            && self.document_scope_for(id).is_some()
            && self
                .text_selection_surface(id)
                .is_some_and(|root| self.is_text_selection_visible(root, id)))
        .then_some(range)
    }

    fn document_leaf_is_current(&self, scope: NodeId, id: NodeId, leaf: &SelectedLeaf) -> bool {
        self.occupant_epoch(id) == Some(leaf.epoch)
            && self.document_scope_for(id) == Some(scope)
            && self.text_edits[id].content_revision() == leaf.revision
    }

    /// Borrows selected text in tree order, joining leaves with a newline.
    pub fn copy_document_selection(&self, scope: NodeId) -> Option<&str> {
        self.document_selection(scope)?;
        self.copy_selection(self.focus_surface(SeatId::PRIMARY)?)
    }

    pub(super) fn document_clipboard(&self, root: NodeId, seat: SeatId) -> Option<&str> {
        let active = self.active_document(seat)?;
        let span = &active.span;
        if active.input.surface.node != root
            || !span.leaves.iter().all(|(&id, leaf)| {
                self.document_leaf_is_current(active.selection.scope(), id, leaf)
            })
        {
            return None;
        }
        Some(span.clipboard.get_or_init(|| {
            let mut text = String::new();
            for (index, &id) in span.order.iter().enumerate() {
                if index != 0 {
                    text.push('\n');
                }
                text.push_str(&self.text_edits[id].draft()[span.leaves[&id].bytes.clone()]);
            }
            text
        }))
    }

    fn take_document_span(&mut self, seat: SeatId) -> DocumentSpan {
        let Some(index) = self
            .document_selections
            .iter()
            .position(|active| active.input.seat.seat == seat)
        else {
            return DocumentSpan::default();
        };
        let mut span = self.document_selections.swap_remove(index).span;
        for id in span.order.drain(..) {
            self.mark_dirty(id, DirtyFlags::PAINT);
        }
        span.leaves.clear();
        let _ = span.clipboard.take();
        span
    }

    pub(crate) fn clear_document_selection(&mut self, seat: SeatId) {
        if !self.document_selections.is_empty() {
            self.take_document_span(seat);
        }
    }

    pub(crate) fn clear_document_selections_in(&mut self, root: NodeId) {
        while let Some(active) = self.document_selections.iter().find(|active| {
            self.is_lexically_within(active.input.occupant.node, root)
                || active
                    .span
                    .order
                    .iter()
                    .any(|&id| self.is_lexically_within(id, root))
        }) {
            self.clear_document_selection(active.input.seat.seat);
        }
    }

    pub(crate) fn refresh_document_spans_in(&mut self, parent: NodeId) {
        if self.document_selections.is_empty() {
            return;
        }
        // Reuse the selection path to repaint both sets of leaves and retire old copy requests.
        let affected: SmallVec<[_; 1]> = self
            .document_selections
            .iter()
            .filter(|active| self.is_lexically_within(parent, active.selection.scope()))
            .map(|active| active.input.seat.seat)
            .collect();
        for seat in affected {
            let Some(selection) = self.active_document(seat).map(|active| active.selection) else {
                self.clear_document_selection(seat);
                continue;
            };
            if !self.select_document_span(
                seat,
                selection.scope(),
                selection.anchor(),
                selection.focus(),
            ) {
                self.clear_document_selection(seat);
            }
        }
    }

    pub(crate) fn clear_document_owner(&mut self, owner: NodeId) {
        while let Some(active) = self
            .document_selections
            .iter()
            .find(|active| active.input.occupant.node == owner)
        {
            self.clear_document_selection(active.input.seat.seat);
        }
    }

    pub(super) fn select_document_all(&mut self, seat: SeatId, scope: NodeId) -> bool {
        let (first, last) = {
            let mut leaves = self.document_leaves(scope);
            let Some(first) = leaves.next() else {
                return false;
            };
            (first, leaves.last().unwrap_or(first))
        };
        self.select_document_span(
            seat,
            scope,
            DocumentTextPoint {
                node: first,
                offset: 0,
            },
            DocumentTextPoint {
                node: last,
                offset: self.text_edits[last].draft().len(),
            },
        )
    }

    pub(super) fn focus_document_point(
        &mut self,
        root: NodeId,
        seat: SeatId,
        point: DocumentTextPoint,
    ) -> bool {
        // Selectable prose may accept explicit focus without participating in tab navigation.
        if self.focused_for_seat(seat) != Some(point.node)
            && (!self.focus_in(
                root,
                seat,
                Some(point.node),
                crate::behaviors::FocusCause::Programmatic,
            ) || self.focused_for_seat(seat) != Some(point.node))
        {
            return false;
        }
        self.set_text_selection(point.node, [point.offset; 2]);
        true
    }

    // Keep ordinary visual movement in the local editor until reaching a leaf edge.
    // Crossing the separator selects exactly one newline, in either direction.
    pub(super) fn extend_document_arrow(&mut self, owner: NodeId, backwards: bool) -> bool {
        let Some(scope) = self.document_scope_for(owner) else {
            return false;
        };
        let seat = self.event_seat();
        let (anchor, mut focus) = if let Some(active) = self.active_document(seat) {
            (active.selection.anchor(), active.selection.focus())
        } else {
            let edit = &self.text_edits[owner];
            let edge = if backwards { 0 } else { edit.draft().len() };
            if edit.caret() != edge {
                return false;
            }
            let [anchor, focus] = edit.visual_selection().map(|caret| DocumentTextPoint {
                node: owner,
                offset: caret.byte,
            });
            (anchor, focus)
        };
        let text = self.text_edits[focus.node].draft();
        if let Some(next) = adjacent_boundary(text, focus.offset, backwards, |_| {}) {
            focus.offset = next;
        } else {
            let adjacent = if backwards {
                self.document_leaves(scope)
                    .take_while(|&id| id != focus.node)
                    .last()
            } else {
                self.document_leaves(scope)
                    .skip_while(|&id| id != focus.node)
                    .nth(1)
            };
            let Some(node) = adjacent else {
                return true;
            };
            focus = DocumentTextPoint {
                node,
                offset: if backwards {
                    self.text_edits[node].draft().len()
                } else {
                    0
                },
            };
        }
        if anchor.node == owner && focus.node == owner {
            self.set_text_selection(owner, [anchor.offset, focus.offset]);
            return true;
        }
        self.select_document_span(seat, scope, anchor, focus)
    }

    pub(super) fn select_document_span(
        &mut self,
        seat: SeatId,
        scope: NodeId,
        mut anchor: DocumentTextPoint,
        mut focus: DocumentTextPoint,
    ) -> bool {
        let (Some(owner), Some(root), Some(scope)) = (
            self.focused_for_seat(seat),
            self.focus_surface(seat),
            self.occupant_id(scope),
        ) else {
            return false;
        };
        if self.document_scope_for(owner) != Some(scope.node)
            || self.visible_text_seat(root, owner) != Some(seat)
        {
            return false;
        }
        for point in [&mut anchor, &mut focus] {
            let Some(edit) = self.current_text_edit(point.node) else {
                return false;
            };
            point.offset = grapheme_floor(edit.draft(), point.offset);
        }
        let (Some(anchor_epoch), Some(focus_epoch)) = (
            self.occupant_epoch(anchor.node),
            self.occupant_epoch(focus.node),
        ) else {
            return false;
        };
        let selection = DocumentSelection {
            scope,
            anchor,
            focus,
            epochs: [anchor_epoch, focus_epoch],
        };
        let Some((start, end)) = selection.ordered_endpoints(self) else {
            return false;
        };
        if selection.is_collapsed() {
            return self.focus_document_point(root, seat, focus);
        }
        let mut span = self.take_document_span(seat);
        // Rotate the focused leaf's revision for deferred clipboard requests and
        // collapse its local selection so clearing the span cannot revive it.
        let caret = self.text_edits[owner].caret();
        self.set_text_selection(owner, [caret; 2]);
        for id in self
            .document_leaves(scope.node)
            .skip_while(|&id| id != start.node)
        {
            let Some(epoch) = self.occupant_epoch(id) else {
                return false;
            };
            let edit = &self.text_edits[id];
            let from = if id == start.node { start.offset } else { 0 };
            let to = if id == end.node {
                end.offset
            } else {
                edit.draft().len()
            };
            span.order.push(id);
            span.leaves.insert(
                id,
                SelectedLeaf {
                    bytes: from..to,
                    epoch,
                    revision: edit.content_revision(),
                },
            );
            if id == end.node {
                break;
            }
        }
        for &id in &span.order {
            self.mark_dirty(id, DirtyFlags::PAINT);
        }
        let Some(input) = self.text_input_stamp(root, seat, owner) else {
            return false;
        };
        self.document_selections.push(ActiveDocument {
            input,
            selection,
            span,
        });
        true
    }
}
