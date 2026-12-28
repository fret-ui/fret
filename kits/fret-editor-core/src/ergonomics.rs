//! Isolated multi-cursor editing commands and bounded bracket matching.
use crate::{
    ChangeError, ChangeSet, EditorDocument, EditorStore, FretGrammar, HighlightTokenKind, MapAssoc,
    MultiCursorEdit, Rope, SelectionSet, SyntaxProvider, TextEdit, TransactionError,
    TransactionOutcome, ViewKey,
    selection::{finalize_post_edit_carets, map_post_edit_selections, touched_lines},
};

pub(crate) fn closing(c: char) -> Option<char> {
    Some(match c {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '<' => '>',
        '"' | '\'' => c,
        _ => return None,
    })
}

pub(crate) fn escaped_quote(rope: &Rope, at: usize, c: char) -> bool {
    matches!(c, '"' | '\'')
        && (0..at)
            .rev()
            .take_while(|&i| rope.byte_at(i) == Some(b'\\'))
            .count()
            % 2
            == 1
}

pub(crate) fn standalone(rope: &Rope, at: usize, c: char) -> bool {
    rope.char_at(at) == Some(c)
        && crate::selection::snap_grapheme_floor_rope(rope, at) == at
        && crate::selection::next_grapheme_boundary_rope(rope, at) == at + c.len_utf8()
}

/// Finds the mate of the bracket at a byte offset within a byte radius.
/// Lexical context starts in code at the left window edge.
pub fn find_matching_bracket(rope: &Rope, byte: usize, radius: usize) -> Option<usize> {
    if !matches!(
        rope.byte_at(byte)?,
        b'(' | b')' | b'[' | b']' | b'{' | b'}' | b'<' | b'>'
    ) {
        return None;
    }
    let start = rope.snap_boundary_ceil(byte.saturating_sub(radius));
    let end = rope.snap_boundary_floor(
        byte.saturating_add(radius)
            .saturating_add(1)
            .min(rope.len_bytes()),
    );
    let slice = rope.slice(start..end).ok()?.to_cow();
    let angles = matches!(rope.byte_at(byte), Some(b'<' | b'>'));
    let mut stack = Vec::new();
    let mut state = 0;
    let mut offset = start;
    for line in slice.split_inclusive(['\r', '\n']) {
        let mut found = None;
        state = FretGrammar.tokenize_line(line, state, &mut |span| {
            let r = span.range();
            let k = span.kind;
            if !matches!(
                k,
                HighlightTokenKind::Punctuation | HighlightTokenKind::Operator
            ) {
                return;
            }
            let pos = offset + r.start;
            let c = line.as_bytes()[r.start] as char;
            // Comparisons and binding arrows must not unbalance structural delimiters.
            if matches!(c, '<' | '>') != angles {
                return;
            }
            if angles && c == '<' && !crate::syntax::is_generic_angle_open(line, r.start) {
                return;
            }
            if angles
                && (line.as_bytes().get(r.end) == Some(&b'=')
                    || c == '>' && line[..r.start].ends_with(['-', '=']))
            {
                return;
            }
            if let Some(close) = closing(c) {
                stack.push((close, pos));
            } else if matches!(c, ')' | ']' | '}' | '>')
                && let Some((expected, open)) = stack.pop()
            {
                if c != expected {
                    stack.clear();
                } else if pos == byte {
                    found = Some(open);
                } else if open == byte {
                    found = Some(pos);
                }
            }
        });
        if found.is_some() {
            return found;
        }
        offset += line.len();
    }
    None
}

fn type_at_cursors(
    rope: &Rope,
    selection: &SelectionSet,
    mut build: impl FnMut(&Rope, usize, usize) -> (String, usize),
) -> Result<MultiCursorEdit, ChangeError> {
    let selection = selection.normalize(rope);
    let mut inserts = Vec::new();
    let mut carets = Vec::new();
    let mut inserted = 0;
    let mut removed = 0;
    for r in selection.ranges() {
        let (text, advance) = build(rope, r.from(), r.to());
        carets.push(r.from() - removed + inserted + advance);
        inserted += text.len();
        removed += r.to() - r.from();
        inserts.push(text);
    }
    let edits: Vec<_> = selection
        .iter()
        .zip(&inserts)
        .map(|(r, s)| TextEdit::replace(r.from(), r.to(), s))
        .collect();
    let changes = ChangeSet::from_edits(rope.len_bytes(), edits)?;
    let selection = finalize_post_edit_carets(rope, &changes, &carets, selection.primary_index())?;
    Ok(MultiCursorEdit { changes, selection })
}

/// Wraps selections, pairs openers and skips matching closers without a text edit.
pub fn plan_insert_pair_or_skip(
    rope: &Rope,
    selection: &SelectionSet,
    c: char,
) -> Result<MultiCursorEdit, ChangeError> {
    type_at_cursors(rope, selection, |rope, a, b| {
        let next = rope.char_at(b);
        let quote = matches!(c, '"' | '\'');
        let escaped = escaped_quote(rope, a, c);
        if a == b
            && !escaped
            && standalone(rope, b, c)
            && (quote || matches!(c, ')' | ']' | '}' | '>'))
        {
            return (String::new(), 1);
        }
        if let Some(close) = closing(c)
            && (a != b
                || !escaped
                    && !next.is_some_and(crate::selection::is_word_char)
                    && !(quote
                        && rope
                            .char_before(a)
                            .is_some_and(crate::selection::is_word_char)))
        {
            let mut s = c.to_string();
            if let Ok(body) = rope.slice(a..b) {
                body.append_to(&mut s);
            }
            let advance = s.len();
            s.push(close);
            (s, advance)
        } else {
            (c.to_string(), c.len_utf8())
        }
    })
}

/// Preserves the local line ending and indentation, splitting an empty block onto three lines.
pub fn plan_smart_newline(
    rope: &Rope,
    selection: &SelectionSet,
    unit: &str,
) -> Result<MultiCursorEdit, ChangeError> {
    type_at_cursors(rope, selection, |rope, a, b| {
        let line = rope.byte_to_line(a);
        let mut eol = rope.line_ending(line).unwrap_or_default().as_str();
        if eol.is_empty() {
            eol = if line == 0 {
                "\n"
            } else {
                rope.line_ending(line - 1).unwrap_or_default().as_str()
            };
        }
        let start = rope.line_start_byte(line).unwrap_or_default();
        let prefix = rope.slice(start..a).expect("normalized range").to_cow();
        let indent = &prefix[..prefix.len() - prefix.trim_start_matches([' ', '\t']).len()];
        let mut text = format!("{eol}{indent}");
        let mut advance = text.len();
        if let Some(c @ ('(' | '[' | '{')) = prefix.trim_end().chars().next_back() {
            text.push_str(unit);
            advance = text.len();
            if closing(c) == rope.char_at(b) {
                text.push_str(eol);
                text.push_str(indent);
            }
        }
        (text, advance)
    })
}

/// Toggles a prefix after indentation on the union of selected nonblank lines.
pub fn plan_toggle_line_comment(
    rope: &Rope,
    selection: &SelectionSet,
    prefix: &str,
) -> Result<MultiCursorEdit, ChangeError> {
    let normalized = selection.normalize(rope);
    let selection = &normalized;
    if prefix.is_empty() || prefix.contains(['\r', '\n']) {
        return Ok(MultiCursorEdit {
            changes: ChangeSet::empty(rope.len_bytes()),
            selection: selection.clone(),
        });
    }
    let prefix = prefix.trim_start();
    if prefix.is_empty() {
        return Ok(MultiCursorEdit {
            changes: ChangeSet::empty(rope.len_bytes()),
            selection: selection.clone(),
        });
    }
    let mut lines = Vec::new();
    for line in touched_lines(rope, selection) {
        let Some(text) = rope.line_text(line) else {
            continue;
        };
        let body = text.trim_start_matches([' ', '\t']);
        if body.is_empty() {
            continue;
        }
        let at = rope.line_start_byte(line).unwrap_or_default() + text.len() - body.len();
        let remove = body
            .strip_prefix(prefix)
            .map(|s| prefix.len() + usize::from(!prefix.ends_with(' ') && s.starts_with(' ')));
        lines.push((at, remove));
    }
    let undo = lines.iter().all(|(_, n)| n.is_some());
    let insert = if prefix.ends_with(' ') {
        prefix.to_owned()
    } else {
        format!("{prefix} ")
    };
    let edits: Vec<_> = lines
        .into_iter()
        .map(|(at, n)| {
            if undo {
                TextEdit::delete(at, at + n.unwrap_or_default())
            } else {
                TextEdit::insert(at, &insert)
            }
        })
        .collect();
    let changes = ChangeSet::from_edits(rope.len_bytes(), edits.iter().copied())?;
    let selection = map_post_edit_selections(rope, &changes, selection, MapAssoc::After)?;
    Ok(MultiCursorEdit { changes, selection })
}
impl EditorDocument {
    /// Deletes empty pairs or falls back to grapheme-aware backspace.
    pub fn smart_backspace(&mut self, time_ms: u64) -> Result<ChangeSet, ChangeError> {
        self.apply_edit(
            self.selection()
                .build_delete_direction(self.rope(), true, true)?,
            time_ms,
        )
    }

    /// Wraps selections, pairs openers and skips matching closers without a text edit.
    pub fn insert_pair_or_skip(&mut self, c: char, time_ms: u64) -> Result<ChangeSet, ChangeError> {
        self.apply_edit(
            plan_insert_pair_or_skip(self.rope(), self.selection(), c)?,
            time_ms,
        )
    }
    /// Preserves the local line ending and indentation, splitting an empty block onto three lines.
    pub fn smart_newline(&mut self, unit: &str, time_ms: u64) -> Result<ChangeSet, ChangeError> {
        self.apply_edit(
            plan_smart_newline(self.rope(), self.selection(), unit)?,
            time_ms,
        )
    }
    /// Toggles a prefix after indentation on the union of selected nonblank lines.
    pub fn toggle_line_comment(
        &mut self,
        prefix: &str,
        time_ms: u64,
    ) -> Result<ChangeSet, ChangeError> {
        self.apply_edit(
            plan_toggle_line_comment(self.rope(), self.selection(), prefix)?,
            time_ms,
        )
    }
}
impl EditorStore {
    /// Wraps selections, pairs openers and skips matching closers without a text edit.
    pub fn insert_pair_or_skip(
        &mut self,
        key: ViewKey,
        c: char,
        time_ms: u64,
    ) -> Result<TransactionOutcome, TransactionError> {
        let view = self.view(key).ok_or(TransactionError::InvalidHandle)?;
        let doc = self.document(view.document()).unwrap();
        let edit = plan_insert_pair_or_skip(doc.rope(), view.selection(), c)?;
        self.submit_edit(key, edit, time_ms)
    }
    /// Preserves the local line ending and indentation, splitting an empty block onto three lines.
    pub fn smart_newline(
        &mut self,
        key: ViewKey,
        unit: &str,
        time_ms: u64,
    ) -> Result<TransactionOutcome, TransactionError> {
        let view = self.view(key).ok_or(TransactionError::InvalidHandle)?;
        let doc = self.document(view.document()).unwrap();
        let edit = plan_smart_newline(doc.rope(), view.selection(), unit)?;
        self.submit_edit(key, edit, time_ms)
    }
    /// Toggles a prefix after indentation on the union of selected nonblank lines.
    pub fn toggle_line_comment(
        &mut self,
        key: ViewKey,
        prefix: &str,
        time_ms: u64,
    ) -> Result<TransactionOutcome, TransactionError> {
        let view = self.view(key).ok_or(TransactionError::InvalidHandle)?;
        let doc = self.document(view.document()).unwrap();
        let edit = plan_toggle_line_comment(doc.rope(), view.selection(), prefix)?;
        self.submit_edit(key, edit, time_ms)
    }
}
