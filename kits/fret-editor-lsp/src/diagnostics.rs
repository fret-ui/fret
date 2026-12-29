//! Diagnostic storage that keeps logical zero-width anchors separate from paint ranges.
use crate::codec::lsp_range_to_byte_range;
use fret_editor_core::{MapAssoc, next_grapheme_boundary_rope, prev_grapheme_boundary_rope};
/// Logical diagnostic tick for headless hosts.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct OverviewMarker {
    /// Zero-based logical row.
    pub line: usize,
    /// Provider severity.
    pub severity: Option<DiagnosticSeverity>,
}

use fret_editor_core::{ChangeDesc, Decoration, PaintStyle, RangeSet, RangeSetBuilder, Rope};
use ls_types::{
    Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, DiagnosticTag, NumberOrString,
};
use std::ops::Range;

/// One canonical diagnostic in UTF-8 byte coordinates.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct DiagnosticEntry {
    /// Exact byte range, including a zero-width anchor.
    pub range: Range<usize>,
    /// True for an anchor supplied as a point by the provider.
    pub origin_zero_width: bool,
    /// LSP severity, defaulting to error.
    pub severity: DiagnosticSeverity,
    /// Human-readable message.
    pub message: String,
    /// Optional diagnostic code.
    pub code: Option<NumberOrString>,
    /// Optional provider name.
    pub source: Option<String>,
    /// LSP tags.
    pub tags: Option<Vec<DiagnosticTag>>,
    /// Related locations.
    pub related_information: Option<Vec<DiagnosticRelatedInformation>>,
    /// Provider-defined data.
    pub data: Option<serde_json::Value>,
    /// Document version associated with this publication.
    pub version: Option<i32>,
}
impl Default for DiagnosticEntry {
    fn default() -> Self {
        Self {
            range: 0..0,
            origin_zero_width: true,
            severity: DiagnosticSeverity::ERROR,
            message: String::new(),
            code: None,
            source: None,
            tags: None,
            related_information: None,
            data: None,
            version: None,
        }
    }
}
impl DiagnosticEntry {
    /// Decodes an LSP diagnostic against a rope snapshot.
    #[must_use]
    pub fn from_lsp(rope: &Rope, diagnostic: Diagnostic, version: Option<i32>) -> Self {
        Self {
            origin_zero_width: diagnostic.range.start == diagnostic.range.end,
            range: lsp_range_to_byte_range(rope, diagnostic.range),
            severity: diagnostic.severity.unwrap_or(DiagnosticSeverity::ERROR),
            message: diagnostic.message,
            code: diagnostic.code,
            source: diagnostic.source,
            tags: diagnostic.tags,
            related_information: diagnostic.related_information,
            data: diagnostic.data,
            version,
        }
    }
}

/// All diagnostics for one document publication.
#[derive(Debug, Clone, Default)]
pub struct DiagnosticStore {
    entries: Vec<DiagnosticEntry>,
}
impl DiagnosticStore {
    /// Creates an empty store.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
    /// Replaces the current publication.
    pub fn replace(&mut self, entries: impl IntoIterator<Item = DiagnosticEntry>) {
        self.entries.clear();
        self.entries.extend(entries);
    }
    /// Decodes and replaces a publication.
    pub fn replace_lsp(
        &mut self,
        rope: &Rope,
        diagnostics: impl IntoIterator<Item = Diagnostic>,
        version: Option<i32>,
    ) {
        self.replace(
            diagnostics
                .into_iter()
                .map(|d| DiagnosticEntry::from_lsp(rope, d, version)),
        );
    }
    /// Returns all canonical entries, including zero-width diagnostics.
    #[must_use]
    pub fn entries(&self) -> &[DiagnosticEntry] {
        &self.entries
    }
    /// Remaps the canonical ranges through an editor change.
    pub fn remap(&mut self, old: &Rope, new: &Rope, desc: &ChangeDesc) {
        let mut cursor = desc.map_cursor();
        self.map_endpoints(old, new, |pos, bias| cursor.map_pos(pos, bias));
    }
    fn map_endpoints(&mut self, old: &Rope, new: &Rope, map: impl FnMut(usize, MapAssoc) -> usize) {
        map_ranges(
            self.entries
                .iter_mut()
                .map(|e| (&mut e.range, e.origin_zero_width)),
            old,
            new,
            map,
        );
        self.entries
            .retain(|e| e.origin_zero_width || !e.range.is_empty());
    }
    /// Preserve logical line and severity even for points with no paintable glyph.
    pub fn to_overview_markers(&self, rope: &Rope) -> Vec<OverviewMarker> {
        self.entries
            .iter()
            .map(|e| OverviewMarker {
                line: rope.byte_to_line(e.range.start),
                severity: Some(e.severity),
            })
            .collect()
    }
    /// Builds visual underline decorations. Zero-width entries are widened only for this result.
    #[must_use]
    pub fn to_decorations(
        &self,
        rope: &Rope,
        style_for: impl Fn(DiagnosticSeverity) -> PaintStyle,
    ) -> RangeSet<Decoration> {
        let mut builder = RangeSetBuilder::with_capacity(self.entries.len());
        for entry in &self.entries {
            let mut start = entry.range.start.min(rope.len_bytes());
            let mut end = entry.range.end.min(rope.len_bytes()).max(start);
            if start == end {
                start = rope.snap_grapheme_floor(start);
                if rope
                    .line_content_range(rope.byte_to_line(start))
                    .is_some_and(|r| start < r.end)
                {
                    end = next_grapheme_boundary_rope(rope, start);
                } else {
                    end = start;
                    start = prev_grapheme_boundary_rope(rope, end);
                }
            }
            if start < end {
                let mut decoration = Decoration::default();
                decoration.paint = style_for(entry.severity);
                decoration
                    .paint
                    .underline
                    .get_or_insert(fret_editor_core::UnderlineStyle::Wavy);
                builder.add(start, end, decoration);
            }
        }
        builder.build()
    }
    /// Converts diagnostics into line-level overview markers.
    #[cfg(feature = "editor-view")]
    #[must_use]
    pub fn to_editor_overview_markers(&self, rope: &Rope) -> Vec<fret_editor::OverviewMarker> {
        self.entries
            .iter()
            .map(|entry| {
                fret_editor::OverviewMarker::new(
                    rope.byte_to_line(entry.range.start),
                    match entry.severity {
                        ls_types::DiagnosticSeverity::ERROR => {
                            fret_editor::DiagnosticSeverity::Error
                        }
                        ls_types::DiagnosticSeverity::WARNING => {
                            fret_editor::DiagnosticSeverity::Warning
                        }
                        ls_types::DiagnosticSeverity::INFORMATION => {
                            fret_editor::DiagnosticSeverity::Info
                        }
                        _ => fret_editor::DiagnosticSeverity::Hint,
                    },
                )
            })
            .collect()
    }
    /// Finds both containing spans and exact zero-width anchors.
    pub fn diagnostics_at(&self, byte: usize) -> impl Iterator<Item = &DiagnosticEntry> {
        self.entries.iter().filter(move |entry| {
            if entry.range.start == entry.range.end {
                entry.range.start == byte
            } else {
                entry.range.start <= byte && byte < entry.range.end
            }
        })
    }
}

// Sort endpoints, not records. Nested ranges can end in the opposite order.
pub(crate) fn map_ranges<'a>(
    ranges: impl Iterator<Item = (&'a mut Range<usize>, bool)>,
    old: &Rope,
    new: &Rope,
    mut map: impl FnMut(usize, MapAssoc) -> usize,
) {
    let mut ranges: Vec<_> = ranges.collect();
    let mut endpoints = Vec::with_capacity(2 * ranges.len());
    for (i, (r, point)) in ranges.iter().enumerate() {
        endpoints.push((old.snap_boundary_floor(r.start), true, i));
        if !point {
            endpoints.push((old.snap_boundary_ceil(r.end), false, i));
        }
    }
    endpoints.sort_unstable();
    for (pos, start, i) in endpoints {
        let r = &mut ranges[i].0;
        if start {
            r.start = map(pos, MapAssoc::After);
        } else {
            r.end = map(pos, MapAssoc::Before);
        }
    }
    for (r, point) in ranges {
        // Check collapse before snapping so a splice forming CRLF cannot resurrect a span.
        let collapsed = point || r.start >= r.end;
        r.start = new.snap_boundary_floor(r.start);
        r.end = if collapsed {
            r.start
        } else {
            new.snap_boundary_ceil(r.end)
        };
    }
}

#[test]
fn nested_diagnostic_endpoints_use_one_forward_sweep() {
    use fret_editor_core::{ChangeSet, TextEdit};
    let n = 8192;
    let old = Rope::from_text(&"ab".repeat(n));
    let mut new = old.clone();
    let changes =
        ChangeSet::from_edits(2 * n, (0..n).map(|i| TextEdit::insert(2 * i, "x"))).unwrap();
    new.apply_change_set(&changes).unwrap();
    let mut store = DiagnosticStore::new();
    store.replace((0..n).rev().map(|i| DiagnosticEntry {
        range: i..2 * n - i,
        origin_zero_width: false,
        ..Default::default()
    }));
    let mut cursor = changes.desc().map_cursor();
    let (mut last, mut calls) = (0, 0);
    store.map_endpoints(&old, &new, |pos, bias| {
        // Each call visits at most one retained section plus sections permanently advanced.
        assert!(pos >= last);
        last = pos;
        calls += 1;
        cursor.map_pos(pos, bias)
    });
    assert_eq!(calls, 2 * n);
    assert_eq!(store.entries().len(), n);
}
