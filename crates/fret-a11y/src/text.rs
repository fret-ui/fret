use rustc_hash::FxHashMap;
use std::{borrow::Cow, ops::Range};

use accesskit::{
    Action, ActionData, ActionRequest, Node, NodeId as AccessId, Role, TextPosition, TextSelection,
    TreeId,
};
use fret_core::{
    NodeId, UiTree,
    text::{
        Affinity, Caret, DocRevision, SemanticRunStamp, SemanticTextRun, TextA11yAction,
        TextA11yProjectionMeta, TextA11ySelection, TextA11ySource, TextDirection, TextEditState,
        TextInputError, TextInputOutcome,
    },
};

use crate::{Nodes, bounds, synthetic_id};

pub(super) fn without_inline_objects(text: &str) -> Cow<'_, str> {
    if text.contains('\u{fffc}') {
        Cow::Owned(text.replace('\u{fffc}', ""))
    } else {
        Cow::Borrowed(text)
    }
}

/// Applies the mounted PIN editor's replacement policy before Core's length limit.
pub(super) fn pin_replacement<'a>(
    tree: &UiTree,
    id: NodeId,
    text: &'a str,
) -> (Cow<'a, str>, Option<[usize; 2]>) {
    use fret_core::text::PinPattern;
    let pattern = match tree.state_attr(id, "data-pin-pattern") {
        Some("numeric") => PinPattern::Numeric,
        Some("alphanumeric") => PinPattern::Alphanumeric,
        Some("any") => PinPattern::Any,
        _ => return (Cow::Borrowed(text), None),
    };
    let length = tree
        .state_attr(id, "data-pin-length")
        .and_then(|v| v.parse().ok());
    match length.zip(tree.text_edit(id)) {
        Some((length, edit)) => pattern.replacement(length, edit, text, false),
        None => (Cow::Borrowed(text), None),
    }
}

#[derive(Debug)]
struct TextRun {
    id: AccessId,
    line: usize,
    bytes: Range<usize>,
    utf16_start: usize,
    hard_break: bool,
    node: Node,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct EditorRevision {
    document: DocRevision,
    run_epoch: u64,
    wrap_width: Option<u32>,
}

impl EditorRevision {
    pub(super) fn current(tree: &UiTree, id: NodeId, edit: &TextEditState) -> Self {
        // Caller-managed bounds may change before the editor installs its next layout.
        let wrap_width = if edit.config().is_none_or(|config| config.multiline) {
            tree.content_bounds(id).map(|bounds| bounds.width.to_bits())
        } else {
            None
        };
        Self {
            document: edit.doc_revision(),
            run_epoch: edit.text_run_epoch(),
            wrap_width,
        }
    }
}

#[derive(Debug)]
pub(super) struct PublishedText {
    stamp: SemanticRunStamp,
    value: Box<str>,
    editor: Option<EditorRevision>,
    runs: Vec<TextRun>,
}

impl PublishedText {
    pub(super) fn stamp(&self, editor: Option<EditorRevision>) -> Option<SemanticRunStamp> {
        let compatible = match (self.editor, editor) {
            (Some(a), Some(b)) => a.run_epoch == b.run_epoch && a.wrap_width == b.wrap_width,
            (None, None) => true,
            _ => false,
        };
        compatible.then_some(self.stamp)
    }
    pub(super) fn reuse(mut self, editor: Option<EditorRevision>) -> Self {
        self.editor = editor;
        self
    }
    pub(super) fn build(
        stamp: SemanticRunStamp,
        value: &str,
        geometry: Vec<SemanticTextRun>,
        editor: Option<EditorRevision>,
        previous: Option<Self>,
        next_id: &mut u64,
    ) -> (Self, Nodes) {
        let previous = previous
            .as_ref()
            .filter(|old| old.stamp(editor).is_some() || old.value.as_ref() != value);
        let mut utf16_start = 0;
        let mut prior = previous.into_iter().flat_map(|old| &old.runs).peekable();
        let mut runs = Vec::with_capacity(geometry.len());
        let mut changes = Vec::new();
        let mut finish = |run: TextRun, old: Option<&Node>| {
            if old != Some(&run.node) {
                changes.push((run.id, run.node.clone()));
            }
            runs.push(run);
        };
        let mut last = None::<(TextRun, Option<&Node>)>;
        for span in geometry {
            while prior.next_if(|old| old.line < span.line()).is_some() {}
            let old = prior.next_if(|old| old.line == span.line()).filter(|old| {
                previous.is_some_and(|previous| {
                    previous.editor.is_none()
                        || (previous.value[old.bytes.clone()] == value[span.bytes()]
                            && old.hard_break == span.hard_break()
                            && old.node.character_lengths() == span.lengths())
                })
            });
            let id = old.map_or_else(|| synthetic_id(next_id), |old| old.id);
            let text = &value[span.bytes()];
            let mut node = run_node(text, &span);
            let line = span.line();
            let bytes = span.bytes();
            let hard_break = span.hard_break();
            let (lengths, word_starts, positions, widths) = span.into_clusters();
            node.set_character_lengths(lengths);
            node.set_character_positions(positions);
            node.set_character_widths(widths);
            node.set_word_starts(word_starts);
            if let Some((mut previous, old)) = last.take() {
                if previous.line == line && !previous.hard_break {
                    previous.node.set_next_on_line(id);
                    node.set_previous_on_line(previous.id);
                }
                finish(previous, old);
            }
            last = Some((
                TextRun {
                    id,
                    utf16_start,
                    line,
                    bytes,
                    hard_break,
                    node,
                },
                old.map(|old| &old.node),
            ));
            utf16_start += text.encode_utf16().count();
        }
        if let Some((run, old)) = last {
            finish(run, old);
        }
        (
            Self {
                stamp,
                value: value.into(),
                editor,
                runs,
            },
            changes,
        )
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = AccessId> + '_ {
        self.runs.iter().map(|run| run.id)
    }

    pub(super) fn selection_revision(&self) -> Option<DocRevision> {
        Some(self.editor?.document)
    }

    pub(super) fn selection(&self, edit: &TextEditState) -> Option<TextSelection> {
        self.selection_revision()?;
        let [anchor, focus] = edit.visual_selection().map(|p| self.position(p));
        Some(TextSelection { anchor, focus })
    }

    fn position(&self, Caret { byte, affinity }: Caret) -> TextPosition {
        let i = self.runs.partition_point(|run| run.bytes.start < byte);
        let preceding = &self.runs[i.saturating_sub(1)];
        let run = if affinity == Affinity::Upstream
            && !(preceding.hard_break && preceding.bytes.end == byte)
        {
            preceding
        } else {
            let i = self.runs.partition_point(|run| run.bytes.end <= byte);
            &self.runs[i.min(self.runs.len() - 1)]
        };
        let character_index = run
            .node
            .character_lengths()
            .iter()
            .scan(run.bytes.start, |end, len| {
                *end += usize::from(*len);
                Some(*end)
            })
            .take_while(|&end| end <= byte)
            .count();
        TextPosition {
            node: run.id,
            character_index,
        }
    }

    pub(super) fn utf16(&self, position: TextPosition) -> Option<(usize, Affinity)> {
        let run = self.runs.iter().find(|run| run.id == position.node)?;
        let lengths = run.node.character_lengths();
        let offset: usize = lengths
            .get(..position.character_index)?
            .iter()
            .map(|&len| usize::from(len))
            .sum();
        let byte = run.bytes.start + offset;
        let affinity = if position.character_index == lengths.len() && !run.bytes.is_empty() {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
        Some((
            run.utf16_start
                + self
                    .value
                    .get(run.bytes.start..byte)?
                    .encode_utf16()
                    .count(),
            affinity,
        ))
    }
}

fn run_node(text: &str, span: &SemanticTextRun) -> Node {
    let mut node = Node::new(Role::TextRun);
    if text.contains('\u{fffc}') {
        // U+200B preserves both UTF-8 and UTF-16 offsets for run geometry and selection.
        node.set_value(text.replace('\u{fffc}', "\u{200b}"));
    } else {
        node.set_value(text);
    }
    node.set_bounds(bounds(span.bounds()));
    node.set_text_direction(match span.direction() {
        TextDirection::Rtl => accesskit::TextDirection::RightToLeft,
        _ => accesskit::TextDirection::LeftToRight,
    });
    node
}

/// A parent and its text children, ready to move into a host's tree update.
#[derive(Debug)]
pub struct WindowedTextProjection {
    parent: AccessId,
    nodes: Nodes,
}
impl WindowedTextProjection {
    /// Published action target. Update the enclosing child list when this rotates.
    pub fn parent_id(&self) -> AccessId {
        self.parent
    }
    /// Parent first, followed by the logical sequence of runs.
    pub fn nodes(&self) -> &[(AccessId, Node)] {
        &self.nodes
    }
    /// Moves the projection into a single tree update without cloning nodes.
    pub fn into_nodes(self) -> Vec<(AccessId, Node)> {
        self.nodes
    }
}

#[derive(Debug)]
struct Publication {
    parent: AccessId,
    meta: TextA11yProjectionMeta,
    runs: FxHashMap<u64, (AccessId, usize)>,
}
impl Publication {
    fn same_authority(&self, meta: TextA11yProjectionMeta) -> bool {
        let old = self.meta;
        old.target_stamp() == meta.target_stamp()
            && old.content_stamp() == meta.content_stamp()
            && old.composition_stamp() == meta.composition_stamp()
            && old.action_incarnation() == meta.action_incarnation()
            && old.is_protected() == meta.is_protected()
            && old.is_windowed() == meta.is_windowed()
            && old.is_readonly() == meta.is_readonly()
            && old.allows_set_value() == meta.allows_set_value()
    }
    fn position(&self, (key, index): (u64, usize)) -> Result<TextPosition, TextInputError> {
        let &(node, len) = self.runs.get(&key).ok_or(TextInputError::OutOfWindow)?;
        if index > len {
            return Err(TextInputError::InvalidBoundary);
        }
        Ok(TextPosition {
            node,
            character_index: index,
        })
    }
    fn endpoint(&self, p: TextPosition) -> Result<(u64, usize), TextInputError> {
        let (&key, _) = self
            .runs
            .iter()
            .find(|(_, (id, _))| *id == p.node)
            .ok_or(TextInputError::OutOfWindow)?;
        self.position((key, p.character_index))?;
        Ok((key, p.character_index))
    }
}

/// Per-editor bridge. Run IDs follow logical keys while parent IDs fence queued actions.
/// Only identities and character counts survive publication, never the window text.
#[derive(Debug)]
pub struct TextA11yAdapter {
    tree: TreeId,
    published: Option<Publication>,
}
impl Default for TextA11yAdapter {
    fn default() -> Self {
        Self::new(TreeId::ROOT)
    }
}
impl TextA11yAdapter {
    /// Creates an adapter bound to a single AccessKit tree.
    pub fn new(tree: TreeId) -> Self {
        Self {
            tree,
            published: None,
        }
    }

    pub(super) fn bind_tree(&mut self, tree: TreeId) {
        self.tree = tree;
    }
    pub(super) fn matches(&self, source: &dyn TextA11ySource) -> bool {
        self.published
            .as_ref()
            .is_some_and(|p| p.meta == source.a11y_meta())
    }
    pub(super) fn owns_run(&self, id: AccessId) -> bool {
        self.published
            .as_ref()
            .is_some_and(|p| p.runs.values().any(|&(run, _)| run == id))
    }

    /// Builds a fresh window, keeping only continuously exposed logical IDs.
    /// An invalid publication revokes the previous action credentials.
    pub fn publish(
        &mut self,
        source: &dyn TextA11ySource,
    ) -> Result<WindowedTextProjection, TextInputError> {
        let meta = source.a11y_meta();
        let previous = self.published.take();
        let parent = previous
            .as_ref()
            .filter(|old| old.same_authority(meta))
            .map_or_else(crate::next_exposure, |old| old.parent);
        let previous = previous.filter(|old| {
            old.meta.target_stamp() == meta.target_stamp()
                && old.meta.content_stamp().doc_id == meta.content_stamp().doc_id
                && old.meta.content_stamp().doc_rev == meta.content_stamp().doc_rev
                && old.meta.composition_stamp() == meta.composition_stamp()
                && old.meta.is_readonly() == meta.is_readonly()
                && old.meta.allows_set_value() == meta.allows_set_value()
                && (old.meta.action_incarnation() == meta.action_incarnation()
                    || old.meta.content_stamp().window_origin_byte
                        != meta.content_stamp().window_origin_byte)
        });
        let mut publication = Publication {
            meta,
            parent,
            runs: FxHashMap::default(),
        };
        let role = if meta.is_protected() {
            Role::PasswordInput
        } else if meta.is_multiline() {
            Role::MultilineTextInput
        } else {
            Role::TextInput
        };
        let mut nodes = vec![(parent, Node::new(role))];
        let node = &mut nodes[0].1;
        node.set_bounds(bounds(meta.bounds()));
        if meta.is_readonly() {
            node.set_read_only();
        }
        if !meta.is_protected() {
            node.add_action(Action::SetTextSelection);
            if !meta.is_readonly() {
                node.add_action(Action::ReplaceSelectedText);
            }
            if meta.allows_set_value() {
                node.add_action(Action::SetValue);
            }
            let mut last_line = None;
            let mut valid = true;
            source.visit_a11y_runs(&mut |item| {
                let key = item.run_key();
                let text = item.text();
                let span = item.run();
                let n = span.lengths().len();
                let mut byte = 0;
                valid &= span.lengths().iter().all(|&len| {
                    byte += usize::from(len);
                    len != 0 && text.is_char_boundary(byte)
                }) && byte == text.len()
                    && n == span.positions().len()
                    && n == span.widths().len()
                    && span.word_starts().iter().all(|&i| usize::from(i) < n);
                if !valid {
                    return;
                }
                let id = previous
                    .as_ref()
                    .and_then(|old| old.runs.get(&key))
                    .map_or_else(crate::next_text_run, |&(id, _)| id);
                if publication.runs.insert(key, (id, n)).is_some() {
                    valid = false;
                    return;
                }
                let mut run = run_node(text, span);
                run.set_character_lengths(span.lengths());
                run.set_character_positions(span.positions());
                run.set_character_widths(span.widths());
                run.set_word_starts(span.word_starts());
                if last_line == Some(span.line())
                    && let Some((prior_id, prior)) = nodes.last_mut()
                {
                    prior.set_next_on_line(id);
                    run.set_previous_on_line(*prior_id);
                }
                last_line =
                    (!span.hard_break() && !text.ends_with(['\n', '\r'])).then_some(span.line());
                nodes[0].1.push_child(id);
                nodes.push((id, run));
            });
            if !valid {
                return Err(TextInputError::InvalidBoundary);
            }
            if let Some(selection) = source.a11y_selection() {
                nodes[0].1.set_text_selection(TextSelection {
                    anchor: publication.position(selection.anchor)?,
                    focus: publication.position(selection.focus)?,
                });
            }
        }
        self.published = Some(publication);
        Ok(WindowedTextProjection { parent, nodes })
    }

    /// Decodes only actions addressed to the currently published exposure and live runs.
    pub fn translate(&self, request: ActionRequest) -> Result<TextA11yAction, TextInputError> {
        use TextInputError::*;
        let current = self.published.as_ref().ok_or(Unavailable)?;
        if request.target_tree != self.tree
            || (request.target_node != current.parent
                && (request.action != Action::SetTextSelection
                    || !self.owns_run(request.target_node)))
        {
            return Err(StaleSession);
        }
        if current.meta.is_protected() {
            return Err(Protected);
        }
        let expected_action_incarnation = current.meta.action_incarnation();
        match (request.action, request.data) {
            (Action::SetTextSelection, Some(ActionData::SetTextSelection(s))) => {
                Ok(TextA11yAction::SetSelection {
                    expected_action_incarnation,
                    selection: TextA11ySelection::new(
                        current.endpoint(s.anchor)?,
                        current.endpoint(s.focus)?,
                    ),
                })
            }
            (Action::ReplaceSelectedText | Action::SetValue, _) if current.meta.is_readonly() => {
                Err(ReadOnly)
            }
            (Action::ReplaceSelectedText, Some(ActionData::Value(value))) => {
                Ok(TextA11yAction::ReplaceSelectedText {
                    expected_action_incarnation,
                    text: value.as_ref().into(),
                })
            }
            (Action::SetValue, Some(ActionData::Value(value)))
                if current.meta.allows_set_value() =>
            {
                Ok(TextA11yAction::SetValue {
                    expected_action_incarnation,
                    text: value.as_ref().into(),
                })
            }
            _ => Err(Rejected),
        }
    }

    /// Rechecks the live source before handing off a stamped action for final validation.
    pub fn apply(
        &self,
        source: &mut dyn TextA11ySource,
        request: ActionRequest,
    ) -> Result<TextInputOutcome, TextInputError> {
        let meta = source.a11y_meta();
        if meta.is_protected() {
            return Err(TextInputError::Protected);
        }
        if !self
            .published
            .as_ref()
            .is_some_and(|p| p.same_authority(meta))
        {
            return Err(TextInputError::StaleSession);
        }
        source.apply_a11y_action(self.translate(request)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use accesskit::{TreeInfo, TreeUpdate};
    use accesskit_consumer::{NodeRef, Tree, TreeChangeHandler};
    use fret_core::Rect;
    use fret_core::{
        TextInputStamp,
        text::{
            ParagraphShapeRequest, ShapedParagraph, TextA11yRunRef, TextLayoutCache, TextStyle,
        },
    };

    struct Source {
        meta: TextA11yProjectionMeta,
        text: String,
        runs: Vec<SemanticTextRun>,
        first: u64,
        selection: Option<TextA11ySelection>,
        accepted: Option<TextA11yAction>,
    }
    impl Source {
        fn new(text: String) -> Self {
            let mut cache = TextLayoutCache::new();
            cache.register_font_bytes(ttf_noto_sans::REGULAR);
            let mut p = ShapedParagraph::default();
            cache.shape_paragraph(
                &ParagraphShapeRequest::new(&text, TextStyle::default()),
                &mut p,
            );
            let mut runs = Vec::new();
            p.collect_semantic_runs([0.0; 2], &mut runs);
            Self {
                meta: TextA11yProjectionMeta::new(
                    TextInputStamp::default(),
                    1,
                    Rect::new(0.0, 0.0, p.width(), p.height()),
                )
                .with_multiline(true),
                text,
                runs,
                first: 0,
                selection: None,
                accepted: None,
            }
        }
        fn scroll(&mut self, first: u64) {
            self.first = first;
            let mut stamp = TextInputStamp::default();
            stamp.content.window_origin_byte = first as usize * 2;
            self.meta = TextA11yProjectionMeta::new(
                stamp,
                self.meta.action_incarnation() + 1,
                self.meta.bounds(),
            )
            .with_windowed(true)
            .with_set_value(true);
        }
    }
    impl TextA11ySource for Source {
        fn a11y_meta(&self) -> TextA11yProjectionMeta {
            self.meta
        }
        fn visit_a11y_runs(&self, visit: &mut dyn FnMut(TextA11yRunRef<'_>)) {
            assert!(!self.meta.is_protected());
            for (i, r) in self.runs.iter().enumerate() {
                visit(TextA11yRunRef::new(
                    self.first + i as u64,
                    &self.text[r.bytes()],
                    r,
                ));
            }
        }
        fn a11y_selection(&self) -> Option<TextA11ySelection> {
            assert!(!self.meta.is_protected());
            self.selection
        }
        fn apply_a11y_action(
            &mut self,
            action: TextA11yAction,
        ) -> Result<TextInputOutcome, TextInputError> {
            if self.meta.action_incarnation() != action.expected_action_incarnation() {
                return Err(TextInputError::StaleSession);
            }
            self.accepted = Some(action);
            Ok(TextInputOutcome::Applied)
        }
    }
    fn request(id: AccessId, action: Action, data: ActionData) -> ActionRequest {
        ActionRequest {
            target_tree: TreeId::ROOT,
            target_node: id,
            action,
            data: Some(data),
        }
    }
    fn value(id: AccessId, action: Action) -> ActionRequest {
        request(id, action, ActionData::Value("value".into()))
    }
    fn selection(id: AccessId, s: TextSelection) -> ActionRequest {
        request(
            id,
            Action::SetTextSelection,
            ActionData::SetTextSelection(s),
        )
    }

    #[test]
    fn stacked_paragraphs_and_hard_breaks_never_link_visual_lines() {
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(ttf_noto_sans::REGULAR);
        let mut source = Source::new("ab".into());
        source.runs.clear();
        for (i, text) in ["a", "b"].into_iter().enumerate() {
            let mut p = ShapedParagraph::default();
            cache.shape_paragraph(
                &ParagraphShapeRequest::new(text, TextStyle::default()),
                &mut p,
            );
            p.collect_semantic_runs([0., i as f32 * 20.], &mut source.runs);
            source.runs[i].set_bytes(i..i + 1);
        }
        assert_eq!(source.runs[1].line(), 1);
        let mut adapter = TextA11yAdapter::default();
        for mut window in [source, Source::new("a\nb".into())] {
            if window.text.contains('\n') {
                for run in &mut window.runs {
                    run.set_layout(0, run.bounds());
                }
            }
            let result = adapter.publish(&window).unwrap();
            assert_eq!(result.nodes().len(), 3);
            assert_eq!(result.nodes()[1].1.next_on_line(), None);
            assert_eq!(result.nodes()[2].1.previous_on_line(), None);
        }
    }

    #[test]
    fn sliding_window_keeps_logical_run_and_fences_old_actions() {
        let mut adapter = TextA11yAdapter::default();
        let mut source = Source::new("x\nx\nx".into());
        source.scroll(40_000);
        source.selection = Some(TextA11ySelection::new((40_001, 1), (40_001, 0)));
        let old = adapter.publish(&source).unwrap();
        let parent = &old.nodes()[0].1;
        let old_selection = *parent.text_selection().unwrap();
        let evicted = parent.children()[0];
        assert!(!parent.supports_action(Action::SetValue));
        assert_eq!(
            adapter.translate(value(old.parent_id(), Action::SetValue)),
            Err(TextInputError::Rejected)
        );
        let queued = adapter
            .translate(value(old.parent_id(), Action::ReplaceSelectedText))
            .unwrap();
        source.scroll(40_001);
        assert_eq!(
            source.apply_a11y_action(queued),
            Err(TextInputError::StaleSession)
        );
        assert_eq!(
            adapter.apply(
                &mut source,
                value(old.parent_id(), Action::ReplaceSelectedText)
            ),
            Err(TextInputError::StaleSession)
        );
        let new = adapter.publish(&source).unwrap();
        assert_ne!(new.parent_id(), old.parent_id());
        let id = new.parent_id();
        assert_eq!(new.nodes()[0].1.text_selection(), Some(&old_selection));
        assert_eq!(new.nodes()[0].1.children()[0], old_selection.focus.node);
        assert_eq!(
            adapter.translate(selection(old.parent_id(), old_selection)),
            Err(TextInputError::StaleSession)
        );
        for action in [Action::ReplaceSelectedText, Action::SetValue] {
            assert_eq!(
                adapter.translate(value(old_selection.focus.node, action)),
                Err(TextInputError::StaleSession)
            );
        }
        let mut invalid = old_selection;
        invalid.focus.node = evicted;
        assert_eq!(
            adapter.translate(selection(id, invalid)),
            Err(TextInputError::OutOfWindow)
        );
        invalid = old_selection;
        invalid.anchor.character_index = usize::MAX;
        assert_eq!(
            adapter.translate(selection(id, invalid)),
            Err(TextInputError::InvalidBoundary)
        );
        assert_eq!(
            adapter.apply(&mut source, selection(id, old_selection)),
            Ok(TextInputOutcome::Applied)
        );
        assert_eq!(
            source.accepted,
            Some(TextA11yAction::SetSelection {
                expected_action_incarnation: source.meta.action_incarnation(),
                selection: source.selection.unwrap()
            })
        );
        assert!(
            adapter
                .apply(&mut source, value(id, Action::ReplaceSelectedText))
                .is_ok()
        );
        assert!(matches!(
            source.accepted,
            Some(TextA11yAction::ReplaceSelectedText { .. })
        ));
    }

    struct Changes;
    impl TreeChangeHandler for Changes {
        fn node_added(&mut self, _: &NodeRef) {}
        fn node_removed(&mut self, _: &NodeRef) {}
        fn node_updated(&mut self, _: &NodeRef, _: &NodeRef) {}
        fn focus_moved(&mut self, _: Option<&NodeRef>, _: Option<&NodeRef>) {}
    }

    #[test]
    fn nested_pinned_item_follows_the_realized_editor_and_custom_text_addresses() {
        use crate::{Accessibility, GraftTarget, VirtualItem, VirtualViewport};
        use fret_core::{
            FocusMode, NodeKind, NodeStyle,
            semantics::{SemanticsNode, SemanticsRole},
        };
        for kind in [NodeKind::Box, NodeKind::Text("editable".into())] {
            let editable = matches!(kind, NodeKind::Text(_));
            let mut tree = UiTree::new();
            let focusable = || NodeStyle::default().with(|s| s.focus_mode = FocusMode::All);
            let list = tree.spawn(NodeKind::Box, focusable());
            tree.node_mut(list)
                .unwrap()
                .set_semantics(Some(SemanticsNode::new(SemanticsRole::ListBox)))
                .unwrap();
            let body = tree
                .spawn_child(list, NodeKind::Box, NodeStyle::default())
                .unwrap();
            let leaf = tree.spawn_child(body, kind, focusable()).unwrap();
            assert!(tree.set_focus_in(list, list));
            let mut bridge = Accessibility::default();
            bridge.set_active(true);
            bridge.set_frame_node_budget(std::num::NonZeroUsize::new(1));
            bridge.set_virtual_viewport(
                &tree,
                VirtualViewport::new(list, 20, 0..0)
                    .with_focused_item(Some((19, VirtualItem::new("pin", Some(leaf))))),
                |_| None,
            );
            let mut cache = TextLayoutCache::new();
            cache.register_font_bytes(ttf_noto_sans::REGULAR);
            let target = GraftTarget::new(TreeId::ROOT, 1.);
            let mut consumer = Tree::new(
                bridge
                    .update(&tree, list, &mut cache, target)
                    .pop()
                    .unwrap(),
                true,
            );
            let owner = bridge.published_id(list).unwrap();
            let original = bridge.published_id(leaf).unwrap();
            assert_eq!(consumer.state().focus_in_tree().locate().0, original);
            let mut prior = original;
            let source = Source::new("custom".into());
            for mode in ["custom", "plain", "editor", "custom", "editor", "plain"] {
                if !editable && mode == "editor" {
                    continue;
                }
                if mode == "custom" {
                    bridge.publish_custom_text(&tree, leaf, &source).unwrap();
                } else {
                    bridge.clear_custom_text(leaf);
                    if editable {
                        tree.set_text_input(leaf, (mode == "editor").then(Default::default));
                    }
                }
                let [update]: [_; 1] = bridge
                    .update(&tree, list, &mut cache, target)
                    .try_into()
                    .unwrap();
                let current = bridge.published_id(leaf).unwrap();
                assert_ne!(prior, current);
                assert_eq!(update.focus, current);
                consumer.update_and_process_changes(update, &mut Changes);
                let state = consumer.state();
                assert_eq!(state.focus_in_tree().locate().0, current);
                assert_eq!(
                    state
                        .node_by_tree_local_id(owner, TreeId::ROOT)
                        .unwrap()
                        .active_descendant()
                        .unwrap()
                        .locate()
                        .0,
                    current
                );
                assert!(state.node_by_tree_local_id(prior, TreeId::ROOT).is_none());
                assert!(!bridge.virtual_targets.contains_key(&prior));
                assert_eq!(bridge.virtual_targets[&current].container, list);
                prior = current;
            }
        }
    }

    #[test]
    fn staged_runs_stay_private_until_the_entire_deferred_slot_commits() {
        use crate::{Accessibility, GraftTarget};
        use fret_core::{FocusMode, NodeKind, NodeStyle};
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        bridge.set_frame_node_budget(std::num::NonZeroUsize::new(1));
        let target = GraftTarget::new(TreeId::ROOT, 1.);
        let mut cache = TextLayoutCache::new();
        let _ = bridge.update(&tree, root, &mut cache, target);
        tree.spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let leaf = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
            )
            .unwrap();
        let mut source = Source::new("hello".into());
        source.selection = Some(TextA11ySelection::new((0, 0), (0, 1)));
        bridge.publish_custom_text(&tree, leaf, &source).unwrap();
        let run = bridge.custom[&leaf].runs[0].0;
        let _ = bridge.update(&tree, root, &mut cache, target);
        assert_eq!(bridge.published_id(leaf), None);
        assert_eq!(bridge.published_node(TreeId::ROOT, run), None);
        assert!(bridge.retain_custom_text(&tree, leaf, &source));
        bridge.update_if_active(&tree, root, &mut cache, target, |_| {});
        assert_eq!(bridge.published_node(TreeId::ROOT, run), None);
        let update = bridge
            .update(&tree, root, &mut cache, target)
            .pop()
            .unwrap();
        let parent = bridge.published_id(leaf).unwrap();
        let shell = &update.nodes.iter().find(|(id, _)| *id == parent).unwrap().1;
        assert_eq!(shell.text_selection().unwrap().focus.node, run);
        assert!(
            update
                .nodes
                .iter()
                .any(|(id, n)| *id == run && n.role() == Role::TextRun)
        );
        assert_eq!(bridge.published_node(TreeId::ROOT, run), Some(leaf));
    }

    #[test]
    fn retained_leaf_grafts_once_rejects_stale_actions_and_retires_without_plaintext() {
        use crate::{Accessibility, ActionResult, GraftTarget};
        use fret_core::{FocusMode, NodeKind, NodeStyle};
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let leaf = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
            )
            .unwrap();
        let mut cache = TextLayoutCache::new();
        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        let mut publish = |bridge: &mut Accessibility, tree: &UiTree, source: Option<&Source>| {
            bridge.begin_custom_text_publish(tree, root, TreeId::ROOT);
            if let Some(source) = source {
                bridge.publish_custom_text(tree, leaf, source).unwrap();
            }
            bridge.finish_custom_text_publish();
            let mut updates = Vec::new();
            bridge.update_if_active_with_scroll(
                tree,
                root,
                &mut cache,
                GraftTarget {
                    tree_id: TreeId::ROOT,
                    scale: 1.,
                },
                Default::default(),
                |make| updates.push(make()),
            );
            assert_eq!(updates.len(), 1);
            let update = updates.pop().unwrap();
            let parent = bridge.published_id(leaf).unwrap();
            assert_eq!(
                update.nodes.iter().filter(|(id, _)| *id == parent).count(),
                1
            );
            (parent, update)
        };
        let mut source = Source::new("x\nx\nx".into());
        source.scroll(50_000);
        source.selection = Some(TextA11ySelection::new((50001, 0), (50001, 1)));
        let (old, first) = publish(&mut bridge, &tree, Some(&source));
        let mut consumer = Tree::new(first, true);
        let node = consumer
            .state()
            .node_by_tree_local_id(old, TreeId::ROOT)
            .unwrap();
        let sel = *node.raw_text_selection().unwrap();
        let evicted = node.data().children()[0];
        assert!(!node.data().supports_action(Action::SetValue));
        assert_eq!(
            bridge.action(&mut tree, value(old, Action::SetValue)),
            ActionResult::Ignored
        );
        let ActionResult::CustomText(id, action) =
            bridge.action(&mut tree, selection(sel.focus.node, sel))
        else {
            panic!("live run")
        };
        assert_eq!(id, leaf);
        source.scroll(50_001);
        assert_eq!(
            source.apply_a11y_action(action),
            Err(TextInputError::StaleSession)
        );
        let (live, update) = publish(&mut bridge, &tree, Some(&source));
        consumer.update_and_process_changes(update, &mut Changes);
        assert_ne!(old, live);
        assert_eq!(
            consumer
                .state()
                .node_by_tree_local_id(live, TreeId::ROOT)
                .unwrap()
                .raw_text_selection(),
            Some(&sel)
        );
        for write in [Action::ReplaceSelectedText, Action::SetValue] {
            assert_eq!(
                bridge.action(&mut tree, value(sel.focus.node, write)),
                ActionResult::Ignored
            );
        }
        for target in [old, evicted] {
            assert_eq!(
                bridge.action(&mut tree, selection(target, sel)),
                ActionResult::Ignored
            );
        }
        let mut long = Source::new(format!("a{}", "\u{301}".repeat(300)));
        long.selection = Some(TextA11ySelection::new(
            (0, 0),
            (
                (long.runs.len() - 1) as u64,
                long.runs.last().unwrap().lengths().len(),
            ),
        ));
        let (id, update) = publish(&mut bridge, &tree, Some(&long));
        consumer.update_and_process_changes(update, &mut Changes);
        let node = consumer
            .state()
            .node_by_tree_local_id(id, TreeId::ROOT)
            .unwrap();
        assert_eq!(node.text_selection().unwrap().text(), long.text);
        assert!(node.data().supports_action(Action::SetValue));
        assert!(matches!(
            bridge.action(&mut tree, value(id, Action::SetValue)),
            ActionResult::CustomText(_, TextA11yAction::SetValue { .. })
        ));
        long.meta = long.meta.with_protected(true);
        let (hidden, update) = publish(&mut bridge, &tree, Some(&long));
        assert!(!format!("{update:?}").contains(&long.text));
        assert!(update.nodes.iter().all(|(_, n)| n.role() != Role::TextRun));
        consumer.update_and_process_changes(update, &mut Changes);
        let node = consumer
            .state()
            .node_by_tree_local_id(hidden, TreeId::ROOT)
            .unwrap();
        assert_eq!(node.role(), Role::PasswordInput);
        assert!(node.children().next().is_none() && node.value().is_none());
        let (base, update) = publish(&mut bridge, &tree, None);
        assert_ne!(base, hidden);
        consumer.update_and_process_changes(update, &mut Changes);
        assert!(
            consumer
                .state()
                .node_by_tree_local_id(hidden, TreeId::ROOT)
                .is_none()
        );
    }

    #[test]
    fn consumer_keeps_caret_run_when_reparented_in_one_update() {
        let host = crate::next_exposure();
        let update = |projection: WindowedTextProjection, initial: bool| {
            let mut root = Node::new(Role::Window);
            let focus = projection.parent_id();
            root.push_child(focus);
            let mut nodes = vec![(host, root)];
            nodes.extend(projection.into_nodes());
            TreeUpdate {
                nodes,
                tree: initial.then(|| TreeInfo::new(host)),
                tree_id: TreeId::ROOT,
                focus,
            }
        };
        let mut adapter = TextA11yAdapter::default();
        let mut source = Source::new("x\nx\nx".into());
        source.scroll(40_000);
        source.selection = Some(TextA11ySelection::new((40_001, 1), (40_001, 0)));
        let mut tree = Tree::new(update(adapter.publish(&source).unwrap(), true), true);
        let selection = *tree.state().focus_in_tree().raw_text_selection().unwrap();
        for first in [40_001, 40_000, 39_999] {
            source.scroll(first);
            tree.update_and_process_changes(
                update(adapter.publish(&source).unwrap(), false),
                &mut Changes,
            );
            let editor = tree.state().focus_in_tree();
            assert_eq!(editor.raw_text_selection(), Some(&selection));
            assert_eq!(editor.text_selection().unwrap().text(), "x");
        }
    }

    #[test]
    fn malformed_publication_revokes_previous_actions() {
        let mut adapter = TextA11yAdapter::default();
        let mut source = Source::new("é".into());
        let original = adapter.publish(&source).unwrap();
        let run = source.runs.pop().unwrap();
        let malformed =
            SemanticTextRun::new(run.bytes(), run.line(), run.bounds(), run.direction())
                .with_hard_break(run.hard_break());
        let (mut lengths, words, positions, widths) = run.into_clusters();
        lengths[0] = 1;
        source
            .runs
            .push(malformed.with_clusters(lengths, words, positions, widths));
        assert_eq!(
            adapter.publish(&source).unwrap_err(),
            TextInputError::InvalidBoundary
        );
        assert_eq!(
            adapter.translate(value(original.parent_id(), Action::SetValue)),
            Err(TextInputError::Unavailable)
        );
    }

    #[test]
    fn privacy_short_circuits_visitors_and_readonly_blocks_replacement() {
        let mut adapter = TextA11yAdapter::default();
        let mut source = Source::new("secret".into());
        let full = adapter.publish(&source).unwrap();
        assert!(full.nodes()[0].1.supports_action(Action::SetValue));
        assert!(
            adapter
                .apply(&mut source, value(full.parent_id(), Action::SetValue))
                .is_ok()
        );
        source.meta = source.meta.with_readonly(true);
        let readonly = adapter.publish(&source).unwrap();
        assert!(
            !readonly.nodes()[0]
                .1
                .supports_action(Action::ReplaceSelectedText)
        );
        assert_eq!(
            adapter.translate(value(readonly.parent_id(), Action::SetValue)),
            Err(TextInputError::ReadOnly)
        );
        source.meta = source.meta.with_protected(true);
        let hidden = adapter.publish(&source).unwrap();
        let node = &hidden.nodes()[0].1;
        assert_eq!(hidden.nodes().len(), 1);
        assert!(
            node.children().is_empty() && node.value().is_none() && node.text_selection().is_none()
        );
        assert_eq!(node.role(), Role::PasswordInput);
        assert!(!node.supports_action(Action::SetTextSelection));
        assert_eq!(
            adapter.translate(value(hidden.parent_id(), Action::ReplaceSelectedText)),
            Err(TextInputError::Protected)
        );
    }

    #[test]
    fn consumer_round_trips_scalar_split_graphemes_and_directed_selection() {
        for len in [257, 601] {
            let mut source = Source::new(format!("a{}", "\u{301}".repeat(len / 2)));
            let mut adapter = TextA11yAdapter::default();
            let last = source.runs.last().unwrap();
            source.selection = Some(TextA11ySelection::new(
                ((source.runs.len() - 1) as u64, last.lengths().len()),
                (0, 0),
            ));
            let window = adapter.publish(&source).unwrap();
            assert_eq!(window.nodes().len(), if len == 257 { 2 } else { 3 });
            let id = window.parent_id();
            let tree = accesskit_consumer::Tree::new(
                TreeUpdate {
                    nodes: window.into_nodes(),
                    tree: Some(TreeInfo::new(id)),
                    tree_id: TreeId::ROOT,
                    focus: id,
                },
                true,
            );
            let root = tree.state().root();
            assert_eq!(root.document_range().text(), source.text);
            assert_eq!(root.text_selection().unwrap().text(), source.text);
            assert_eq!(
                root.text_selection_anchor()
                    .unwrap()
                    .to_global_utf16_index(),
                source.text.encode_utf16().count()
            );
            assert_eq!(
                root.text_selection_focus().unwrap().to_global_utf16_index(),
                0
            );
            let endpoints = root.text_selection().unwrap().to_text_selection();
            assert!(adapter.apply(&mut source, selection(id, endpoints)).is_ok());
        }
    }
}
