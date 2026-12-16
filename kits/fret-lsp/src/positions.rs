use fret_tooling::{ByteSpan, Position as Offset, Source, TextEdit as Edit};
use tower_lsp_server::ls_types::{
    OneOf, OptionalVersionedTextDocumentIdentifier, Position, Range,
    TextDocumentContentChangeEvent, TextDocumentEdit, TextEdit, Uri,
};

pub(crate) fn offset(source: &Source, position: Position) -> Option<usize> {
    source.clamped_byte_offset(Offset {
        line: position.line as usize,
        character: position.character as usize,
    })
}

pub(crate) fn span(source: &Source, range: Range) -> Option<ByteSpan> {
    let start = offset(source, range.start)?;
    let end = offset(source, range.end)?;
    (start <= end).then_some(ByteSpan { start, end })
}

pub(crate) fn range(source: &Source, span: ByteSpan) -> Option<Range> {
    if span.start > span.end {
        return None;
    }
    let position = |byte| {
        let position = source.position(byte)?;
        Some(Position::new(
            position.line.try_into().ok()?,
            position.character.try_into().ok()?,
        ))
    };
    Some(Range::new(position(span.start)?, position(span.end)?))
}

pub(crate) fn apply_changes(
    source: &Source,
    changes: impl IntoIterator<Item = TextDocumentContentChangeEvent>,
) -> Option<(Source, Vec<Edit>)> {
    let mut edits = Vec::new();
    let mut candidate = source.clone();
    for change in changes {
        candidate = if let Some(selection) = change.range {
            let selection = span(&candidate, selection)?;
            if change.range_length.is_some_and(|length| {
                candidate.text()[selection.start..selection.end]
                    .encode_utf16()
                    .count()
                    != length as usize
            }) {
                return None;
            }
            let edit = Edit {
                start: selection.start,
                end: selection.end,
                replacement: change.text,
            };
            let next = candidate
                .apply(candidate.version(), std::slice::from_ref(&edit))
                .ok()?;
            edits.push(edit);
            next
        } else {
            edits.clear();
            let before = source.text();
            let after = &change.text;
            let start = before
                .chars()
                .zip(after.chars())
                .take_while(|(a, b)| a == b)
                .map(|(c, _)| c.len_utf8())
                .sum::<usize>();
            let suffix = before[start..]
                .chars()
                .rev()
                .zip(after[start..].chars().rev())
                .take_while(|(a, b)| a == b)
                .map(|(c, _)| c.len_utf8())
                .sum::<usize>();
            edits.push(Edit {
                start,
                end: before.len() - suffix,
                replacement: after[start..after.len() - suffix].to_owned(),
            });
            Source::new(candidate.uri(), change.text)
        };
    }
    Some((candidate, edits))
}

pub(crate) fn document_edit(
    source: &Source,
    uri: Uri,
    version: Option<i32>,
    edits: &[Edit],
) -> Option<TextDocumentEdit> {
    source.apply(source.version(), edits).ok()?;
    let edits = edits
        .iter()
        .map(|edit| text_edit(source, edit).map(OneOf::Left))
        .collect::<Option<Vec<_>>>()?;
    Some(TextDocumentEdit {
        text_document: OptionalVersionedTextDocumentIdentifier { uri, version },
        edits,
    })
}

pub(crate) fn text_edit(source: &Source, edit: &Edit) -> Option<TextEdit> {
    Some(TextEdit {
        range: range(
            source,
            ByteSpan {
                start: edit.start,
                end: edit.end,
            },
        )?,
        new_text: edit.replacement.clone(),
    })
}
