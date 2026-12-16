use std::{borrow::Cow, ops::Range};

use accesskit::{Node, NodeId as AccessId, Role, TextPosition, TextSelection};
use fret_core::{
    NodeId, UiTree,
    text::{
        Affinity, Caret, DocRevision, SemanticRunStamp, SemanticTextRun, TextDirection,
        TextEditState,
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
            while prior.next_if(|old| old.line < span.line).is_some() {}
            let old = prior.next_if(|old| old.line == span.line).filter(|old| {
                previous.is_some_and(|previous| {
                    previous.editor.is_none()
                        || (previous.value[old.bytes.clone()] == value[span.bytes.clone()]
                            && old.hard_break == span.hard_break
                            && old.node.character_lengths() == span.lengths)
                })
            });
            let id = old.map_or_else(|| synthetic_id(next_id), |old| old.id);
            let mut node = Node::new(Role::TextRun);
            let text = &value[span.bytes.clone()];
            if text.contains('\u{fffc}') {
                // U+200B preserves both UTF-8 and UTF-16 offsets for run geometry and selection.
                node.set_value(text.replace('\u{fffc}', "\u{200b}"));
            } else {
                node.set_value(text);
            }
            node.set_bounds(bounds(span.bounds));
            node.set_text_direction(match span.direction {
                TextDirection::Rtl => accesskit::TextDirection::RightToLeft,
                _ => accesskit::TextDirection::LeftToRight,
            });
            node.set_character_lengths(span.lengths);
            node.set_character_positions(span.positions);
            node.set_character_widths(span.widths);
            node.set_word_starts(span.word_starts);
            if let Some((mut previous, old)) = last.take() {
                if previous.line == span.line {
                    previous.node.set_next_on_line(id);
                    node.set_previous_on_line(previous.id);
                }
                finish(previous, old);
            }
            last = Some((
                TextRun {
                    id,
                    utf16_start,
                    line: span.line,
                    bytes: span.bytes,
                    hard_break: span.hard_break,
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
