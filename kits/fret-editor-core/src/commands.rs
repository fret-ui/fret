//! Semantic commands independent of key bindings and platform conventions.
use crate::*;
use unicode_segmentation::UnicodeSegmentation;
/// Logical navigation target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Movement {
    /// Previous extended grapheme.
    Left,
    /// Next extended grapheme.
    Right,
    /// Previous Unicode word start.
    WordLeft,
    /// Next Unicode word end.
    WordRight,
    /// Previous logical line.
    Up,
    /// Next logical line.
    Down,
    /// Logical line start.
    LineStart,
    /// Logical line content end.
    LineEnd,
    /// First byte.
    DocumentStart,
    /// Last byte boundary.
    DocumentEnd,
}
/// Platform-neutral editor actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CommandId {
    /// Move all active heads and collapse selections.
    Move(Movement),
    /// Move heads while retaining anchors.
    Extend(Movement),
    /// Select the entire text.
    SelectAll,
    /// Select the logical line at each head.
    SelectLine,
    /// Select words at heads.
    SelectWord,
    /// Add vertically adjacent cursors.
    AddCursorAbove,
    /// Add vertically adjacent cursors.
    AddCursorBelow,
    /// Add the next matching occurrence.
    AddNextOccurrence,
    /// Delete previous cluster or selection.
    DeleteBackward,
    /// Delete next cluster or selection.
    DeleteForward,
    /// Delete to previous word.
    DeleteWordBackward,
    /// Delete to next word.
    DeleteWordForward,
    /// Remove selected lines.
    DeleteLine,
    /// Insert LF.
    InsertNewline,
    /// Insert tab.
    InsertTab,
    /// Indent selected lines by one tab.
    Indent,
    /// Remove one tab or up to four spaces.
    Outdent,
    /// Revert the last group.
    Undo,
    /// Replay the next group.
    Redo,
    /// Collapse an inclusive line interval.
    Fold(FoldRange),
    /// Reveal an exact interval.
    Unfold(FoldRange),
    /// Toggle one interval.
    ToggleFold(FoldRange),
    /// Reveal every line in this view.
    UnfoldAll,
}
fn destination(rope: &Rope, r: &SelectionRange, m: Movement) -> usize {
    use Movement::*;
    let p = r.head;
    let line = rope.byte_to_line(p);
    let range = rope.line_content_range(line).unwrap();
    match m {
        Left => prev_grapheme_boundary_rope(rope, p),
        Right => next_grapheme_boundary_rope(rope, p),
        WordLeft => rope
            .line_text(line)
            .unwrap()
            .unicode_word_indices()
            .rev()
            .find(|(a, _)| range.start + a < p)
            .map_or_else(
                || prev_grapheme_boundary_rope(rope, range.start),
                |(a, _)| range.start + a,
            ),
        WordRight => rope
            .line_text(line)
            .unwrap()
            .unicode_word_indices()
            .map(|(a, s)| range.start + a + s.len())
            .find(|&end| end > p)
            .unwrap_or_else(|| next_grapheme_boundary_rope(rope, range.end)),
        LineStart => range.start,
        LineEnd => range.end,
        DocumentStart => 0,
        DocumentEnd => rope.len_bytes(),
        Up | Down => {
            let next = if m == Up {
                line.saturating_sub(1)
            } else {
                (line + 1).min(rope.line_count() - 1)
            };
            let col = r
                .goal_x
                .map_or_else(|| rope.byte_to_line_col(p).unwrap().col, |x| x as usize);
            rope.line_col_to_byte(next, col)
                .unwrap_or_else(|_| rope.line_content_range(next).unwrap().end)
        }
    }
}
impl EditorStore {
    pub(crate) fn submit_edit(
        &mut self,
        key: ViewKey,
        edit: MultiCursorEdit,
        time: u64,
    ) -> Result<TransactionOutcome, TransactionError> {
        let doc = self.view(key).ok_or(TransactionError::InvalidHandle)?.doc;
        let (changes, selection) = edit.into_parts();
        let tx = Transaction::new(changes, EditOrigin::UserInput, time)
            .with_selection(selection)
            .at_revision(self.document(doc).unwrap().revision());
        self.dispatch_transaction(doc, Some(key), tx)
    }
    /// Executes a logical action with an injected monotonic timestamp.
    pub fn execute_command(
        &mut self,
        key: ViewKey,
        command: CommandId,
        time: u64,
    ) -> Result<TransactionOutcome, TransactionError> {
        use CommandId::*;
        let v = self.view(key).ok_or(TransactionError::InvalidHandle)?;
        let doc = v.doc;
        let rope = self.document(doc).unwrap().rope();
        let s = &v.selection;
        let mapped = |f: &dyn Fn(&SelectionRange) -> SelectionRange| {
            SelectionSet::from_ranges(s.iter().map(f), s.primary_index(), rope)
        };
        let selection = match command {
            Undo | Redo => return self.traverse(key, command == Redo, time),
            Fold(_) | Unfold(_) | ToggleFold(_) | UnfoldAll => {
                let folds = self.folds_mut(key).unwrap();
                match command {
                    Fold(r) => {
                        folds.collapse(r);
                    }
                    Unfold(r) => {
                        folds.unfold(r);
                    }
                    ToggleFold(r) => folds.toggle_fold(r),
                    _ => folds.unfold_all(),
                }
                return Ok(TransactionOutcome::Unchanged);
            }
            Move(m) | Extend(m) => {
                self.map_selection(key, None, |rope, r| {
                    let p = match (command, r.is_collapsed()) {
                        (Move(Movement::Left), false) => r.from(),
                        (Move(Movement::Right), false) => r.to(),
                        _ => destination(rope, r, m),
                    };
                    let mut next = SelectionRange::new(
                        if matches!(command, Extend(_)) {
                            r.anchor
                        } else {
                            p
                        },
                        p,
                    )
                    .with_affinity(r.affinity);
                    if matches!(m, Movement::Up | Movement::Down) {
                        next.goal_x = r
                            .goal_x
                            .or_else(|| Some(rope.byte_to_line_col(r.head).unwrap().col as f32));
                    }
                    next
                })?;
                return Ok(TransactionOutcome::Unchanged);
            }
            SelectAll => Some(SelectionSet::single(SelectionRange::new(
                0,
                rope.len_bytes(),
            ))),
            SelectWord => Some(mapped(&|r| {
                word_range_at(rope, r.head).map_or(*r, |w| SelectionRange::new(w.start, w.end))
            })),
            SelectLine => Some(mapped(&|r| {
                let line = rope.line_range(rope.byte_to_line(r.head)).unwrap();
                SelectionRange::new(line.start, line.end)
            })),
            AddCursorAbove => Some(s.add_cursor_above(rope)),
            AddCursorBelow => Some(s.add_cursor_below(rope)),
            AddNextOccurrence => Some(s.select_next_occurrence(rope)),
            _ => None,
        };
        if let Some(s) = selection {
            self.set_selection(key, s)?;
            return Ok(TransactionOutcome::Unchanged);
        }
        let edit = plan_command_edit(rope, s, command, usize::MAX)?.expect("editing command");
        let group = match command {
            DeleteBackward => HistoryGroupKind::DeleteBackward,
            DeleteForward => HistoryGroupKind::DeleteForward,
            _ => HistoryGroupKind::Isolated,
        };
        let (changes, selection) = edit.into_parts();
        self.dispatch_transaction(
            doc,
            Some(key),
            Transaction::new(changes, EditOrigin::UserInput, time)
                .with_history(HistoryPolicy::Record(group))
                .with_selection(selection),
        )
    }
}

/// Plan text mutations without touching the store. Navigation, history and folds return `None`.
pub fn plan_command_edit(
    rope: &Rope,
    s: &SelectionSet,
    command: CommandId,
    budget: usize,
) -> Result<Option<MultiCursorEdit>, ChangeError> {
    use CommandId::*;
    if matches!(command, InsertNewline | InsertTab) && s.len() > budget {
        return Err(ChangeError::ExpansionLimit);
    }
    let mapped = |f: &dyn Fn(&SelectionRange) -> SelectionRange| {
        SelectionSet::from_ranges(s.iter().map(f), s.primary_index(), rope)
    };
    let edit = match command {
        DeleteBackward => s.build_backspace(rope)?,
        DeleteForward => s.build_delete_forward(rope)?,
        DeleteWordBackward | DeleteWordForward => {
            let m = if command == DeleteWordBackward {
                Movement::WordLeft
            } else {
                Movement::WordRight
            };
            mapped(&|r| {
                if r.is_collapsed() {
                    SelectionRange::new(r.head, destination(rope, r, m))
                } else {
                    *r
                }
            })
            .build_insert_text(rope, "")?
        }
        DeleteLine => {
            // Group whole adjacent lines before assigning the final run
            // ownership of its preceding terminator.
            let mut runs: Vec<(usize, usize)> = Vec::new();
            let mut primary = 0;
            for (i, r) in s.iter().enumerate() {
                let first = rope.byte_to_line(r.from());
                let last = rope.byte_to_line(r.to().saturating_sub(1).max(r.from()));
                if let Some((_, end)) = runs.last_mut()
                    && first <= *end + 1
                {
                    *end = last.max(*end);
                } else {
                    runs.push((first, last));
                }
                if i == s.primary_index() {
                    primary = runs.len() - 1;
                }
            }
            let ranges = runs.into_iter().map(|(first, last)| {
                let start = if first > 0 && last + 1 == rope.line_count() {
                    rope.line_content_range(first - 1).unwrap().end
                } else {
                    rope.line_start_byte(first).unwrap()
                };
                SelectionRange::new(start, rope.line_range(last).unwrap().end)
            });
            SelectionSet::from_ranges(ranges, primary, rope).build_insert_text(rope, "")?
        }
        InsertNewline => s.build_insert_text(rope, "\n")?,
        InsertTab => s.build_insert_text(rope, "\t")?,
        Indent => s.build_indent_bounded(rope, "\t", budget)?,
        Outdent => s.build_outdent(rope, 4)?,
        _ => return Ok(None),
    };
    Ok(Some(edit))
}
