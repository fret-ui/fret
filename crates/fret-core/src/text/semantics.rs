use std::{iter::Peekable, ops::Range};

use fret_render::Rect;
use parley::layout::BreakReason;
use unicode_segmentation::UnicodeSegmentation;

use super::{
    Affinity, Caret, DocRevision, TextDirection, TextLayout, Utf16Range, geometry::DisplayMap,
};
use crate::{NodeId, UiTree};

/// A directional span of a laid-out line in logical text order.
#[derive(Debug)]
pub struct SemanticTextRun {
    pub(crate) bytes: Range<usize>,
    pub(crate) line: usize,
    pub(crate) bounds: Rect,
    pub(crate) direction: TextDirection,
    pub(crate) lengths: Vec<u8>,
    pub(crate) word_starts: Vec<u8>,
    pub(crate) positions: Vec<f32>,
    pub(crate) widths: Vec<f32>,
    pub(crate) hard_break: bool,
}

impl SemanticTextRun {
    /// Rebases the run's byte range in a larger document.
    pub fn set_bytes(&mut self, bytes: Range<usize>) {
        self.bytes = bytes;
    }

    /// Updates the line and rectangle when positioning an existing run in a viewport.
    pub fn set_layout(&mut self, line: usize, bounds: Rect) {
        self.line = line;
        self.bounds = bounds;
    }

    /// Copies a run into retained storage, reusing the cluster buffers and rebasing its source range.
    pub fn copy_from_run(&mut self, source: &Self, bytes: Range<usize>) {
        let Self {
            bytes: _,
            line,
            bounds,
            direction,
            lengths,
            word_starts,
            positions,
            widths,
            hard_break,
        } = source;
        self.bytes = bytes;
        self.line = *line;
        self.bounds = *bounds;
        self.direction = *direction;
        self.lengths.clone_from(lengths);
        self.word_starts.clone_from(word_starts);
        self.positions.clone_from(positions);
        self.widths.clone_from(widths);
        self.hard_break = *hard_break;
    }

    /// Transfers the parallel cluster buffers to an accessibility adapter without cloning.
    pub fn into_clusters(self) -> (Vec<u8>, Vec<u8>, Vec<f32>, Vec<f32>) {
        (self.lengths, self.word_starts, self.positions, self.widths)
    }

    /// Positions this run in logical pixels.
    #[must_use]
    pub fn with_bounds(mut self, bounds: Rect) -> Self {
        self.bounds = bounds;
        self
    }

    /// Sets the zero-based visual line index.
    #[must_use]
    pub fn with_line(mut self, line: usize) -> Self {
        self.line = line;
        self
    }

    /// Rebases the source byte range without changing cluster data.
    #[must_use]
    pub fn with_bytes(mut self, bytes: Range<usize>) -> Self {
        self.bytes = bytes;
        self
    }

    /// Starts a directional run with no cluster data or explicit line break.
    pub const fn new(
        bytes: Range<usize>,
        line: usize,
        bounds: Rect,
        direction: TextDirection,
    ) -> Self {
        Self {
            bytes,
            line,
            bounds,
            direction,
            lengths: Vec::new(),
            word_starts: Vec::new(),
            positions: Vec::new(),
            widths: Vec::new(),
            hard_break: false,
        }
    }

    /// Half-open source byte range in logical reading order.
    pub const fn bytes(&self) -> Range<usize> {
        self.bytes.start..self.bytes.end
    }

    /// Zero-based index of the laid-out line.
    pub const fn line(&self) -> usize {
        self.line
    }

    /// Run rectangle in logical pixels relative to the node's layout box.
    pub const fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Resolved reading direction of this run.
    pub const fn direction(&self) -> TextDirection {
        self.direction
    }

    /// UTF-8 byte lengths in reading order, usually one entry per shaped cluster.
    pub const fn lengths(&self) -> &[u8] {
        self.lengths.as_slice()
    }

    /// Indices into `lengths` at which Unicode words start.
    pub const fn word_starts(&self) -> &[u8] {
        self.word_starts.as_slice()
    }

    /// Logical-pixel offsets from the run's leading edge, corresponding to `lengths`.
    pub const fn positions(&self) -> &[f32] {
        self.positions.as_slice()
    }

    /// Logical-pixel widths corresponding to `lengths`.
    pub const fn widths(&self) -> &[f32] {
        self.widths.as_slice()
    }

    /// Whether this run ends its line at an explicit line break.
    pub const fn hard_break(&self) -> bool {
        self.hard_break
    }

    /// Indicates whether the run ends with an explicit line break.
    #[must_use]
    pub const fn with_hard_break(mut self, hard_break: bool) -> Self {
        self.hard_break = hard_break;
        self
    }

    /// Replaces the parallel cluster arrays in logical reading order.
    #[must_use]
    pub fn with_clusters(
        mut self,
        lengths: Vec<u8>,
        word_starts: Vec<u8>,
        positions: Vec<f32>,
        widths: Vec<f32>,
    ) -> Self {
        self.lengths = lengths;
        self.word_starts = word_starts;
        self.positions = positions;
        self.widths = widths;
        self
    }
}

impl super::TextEditState {
    /// Expands directed native character ranges to extended graphemes. A collapsed
    /// position inside a cluster snaps toward its visual affinity, staying collapsed.
    pub fn normalize_semantic_selection(
        &self,
        mut endpoints: [(usize, Affinity); 2],
    ) -> Option<[(usize, Affinity); 2]> {
        let [a, b] = endpoints.map(|p| p.0);
        let endpoints_affinity = endpoints[1].1;
        for (units, affinity) in &mut endpoints {
            let byte = self
                .utf16_byte_range(Utf16Range::new(*units, *units))?
                .start;
            let leading = if a == b {
                endpoints_affinity == Affinity::Downstream
            } else {
                *units == a.min(b)
            };
            let aligned = if leading {
                super::edit::grapheme_floor(self.draft(), byte)
            } else {
                super::edit::grapheme_ceil(self.draft(), byte)
            };
            if aligned != byte {
                *units = self.utf16_offset(aligned);
                *affinity = if leading {
                    Affinity::Downstream
                } else {
                    Affinity::Upstream
                };
            }
        }
        Some(endpoints)
    }
}

impl UiTree {
    /// Applies directed UTF-16 selection endpoints from a published editor revision.
    /// The revision also identifies the editor incarnation. Both endpoints must be
    /// grapheme boundaries in the current draft.
    #[must_use]
    pub fn validate_and_apply_text_selection(
        &mut self,
        id: NodeId,
        doc_revision: DocRevision,
        (anchor, anchor_affinity): (usize, Affinity),
        (focus, focus_affinity): (usize, Affinity),
    ) -> bool {
        let units = Utf16Range::new(anchor.min(focus), anchor.max(focus));
        let Some(bytes) = self
            .current_text_edit(id)
            .filter(|edit| edit.doc_revision() == doc_revision)
            .and_then(|edit| edit.utf16_byte_range(units))
        else {
            return false;
        };
        let [anchor, focus] = if anchor <= focus {
            [bytes.start, bytes.end]
        } else {
            [bytes.end, bytes.start]
        };
        self.set_visual_selection(
            id,
            [
                Caret {
                    byte: anchor,
                    affinity: anchor_affinity,
                },
                Caret {
                    byte: focus,
                    affinity: focus_affinity,
                },
            ],
            None,
        )
    }
}

struct LineRuns {
    run: SemanticTextRun,
    x: f32,
}

impl LineRuns {
    fn new(line: usize, byte: usize, bounds: Rect, direction: TextDirection) -> Self {
        Self {
            run: SemanticTextRun {
                bytes: byte..byte,
                line,
                bounds,
                direction,
                lengths: Vec::new(),
                word_starts: Vec::new(),
                positions: Vec::new(),
                widths: Vec::new(),
                hard_break: false,
            },
            x: bounds.x,
        }
    }

    fn push(
        &mut self,
        output: &mut Vec<SemanticTextRun>,
        text: &str,
        direction: TextDirection,
        edges: [f32; 2],
        words: &mut Peekable<impl Iterator<Item = usize>>,
    ) {
        let width = (edges[1] - edges[0]).abs();
        if let Ok(length) = u8::try_from(text.len()) {
            self.character(
                output,
                length,
                direction,
                edges[0].min(edges[1]),
                width,
                words,
            );
        } else {
            // A single grapheme can exceed the byte-length field. Keep its geometry on
            // the leading scalar and preserve the remaining bytes at its trailing edge.
            for (i, ch) in text.chars().enumerate() {
                let (x, width) = if i == 0 {
                    (edges[0].min(edges[1]), width)
                } else {
                    (edges[1], 0.0)
                };
                self.character(output, ch.len_utf8() as u8, direction, x, width, words);
            }
        }
        self.x = edges[1];
    }

    fn character(
        &mut self,
        output: &mut Vec<SemanticTextRun>,
        length: u8,
        direction: TextDirection,
        x: f32,
        width: f32,
        words: &mut Peekable<impl Iterator<Item = usize>>,
    ) {
        let byte = self.run.bytes.end;
        if !self.run.lengths.is_empty()
            && (self.run.direction != direction || self.run.lengths.len() == usize::from(u8::MAX))
        {
            self.split(output, direction);
        }
        self.run.direction = direction;
        while words.next_if(|&offset| offset < byte).is_some() {}
        if words.next_if(|&offset| offset == byte).is_some() {
            self.run.word_starts.push(self.run.lengths.len() as u8);
        }
        self.run.bytes.end += usize::from(length);
        self.run.lengths.push(length);
        self.run.positions.push(x);
        self.run.widths.push(width);
    }

    fn split(&mut self, output: &mut Vec<SemanticTextRun>, direction: TextDirection) {
        let next = Self::new(
            self.run.line,
            self.run.bytes.end,
            self.run.bounds,
            direction,
        );
        output.push(std::mem::replace(self, next).finish(false));
    }

    fn fill_gap(
        &mut self,
        output: &mut Vec<SemanticTextRun>,
        value: &str,
        end: usize,
        words: &mut Peekable<impl Iterator<Item = usize>>,
    ) {
        let direction = self.run.direction;
        if let Some(gap) = value.get(self.run.bytes.end..end) {
            for grapheme in gap.graphemes(true) {
                self.push(output, grapheme, direction, [self.x; 2], words);
            }
        }
    }

    fn finish(self, hard_break: bool) -> SemanticTextRun {
        let mut run = self.run;
        if !run.positions.is_empty() {
            let (left, right) = run.positions.iter().zip(&run.widths).fold(
                (f32::INFINITY, f32::NEG_INFINITY),
                |(left, right), (&x, &width)| (left.min(x), right.max(x + width)),
            );
            run.bounds.x = left;
            run.bounds.width = right - left;
            for (x, &width) in run.positions.iter_mut().zip(&run.widths) {
                *x = if run.direction == TextDirection::Rtl {
                    right - (*x + width)
                } else {
                    *x - left
                };
            }
        }
        run.hard_break = hard_break;
        run
    }
}

pub(super) fn direction(rtl: bool) -> TextDirection {
    if rtl {
        TextDirection::Rtl
    } else {
        TextDirection::Ltr
    }
}

pub(super) fn shape_runs(
    value: &str,
    layout: &TextLayout,
    origin: Rect,
    map: Option<&DisplayMap>,
    editor_vertical: Option<[f32; 2]>,
) -> Vec<SemanticTextRun> {
    let mut output = Vec::new();
    collect_runs(value, layout, origin, map, editor_vertical, &mut output);
    output
}

pub(super) fn collect_runs(
    value: &str,
    layout: &TextLayout,
    origin: Rect,
    map: Option<&DisplayMap>,
    editor_vertical: Option<[f32; 2]>,
    output: &mut Vec<SemanticTextRun>,
) {
    let first = output.len();
    let scale = layout.scale();
    let mut words = value
        .unicode_word_indices()
        .map(|(byte, _)| byte)
        .peekable();
    let mut visual_runs = Vec::new();
    let mut byte = 0;
    for (index, line) in layout.lines().enumerate() {
        let m = line.metrics();
        let x = m.inline_min_coord + m.offset;
        let [top, bottom] =
            editor_vertical.unwrap_or([m.content_block_min_coord, m.content_block_max_coord]);
        let bounds = Rect::new(
            origin.x + x / scale,
            origin.y + top / scale,
            0.0,
            (bottom - top) / scale,
        );
        let mut spans = LineRuns::new(index, byte, bounds, direction(layout.is_rtl()));
        let mut pen = x;
        for (visual_index, run) in line.runs().enumerate() {
            let next = pen + run.advance();
            visual_runs.push((run, [pen, next], visual_index));
            pen = next;
        }
        visual_runs.sort_by_key(|(run, _, _)| run.text_range().start);
        let mut previous_visual = None;
        for (run, [left, right], visual_index) in visual_runs.drain(..) {
            let rtl = run.is_rtl();
            let direction = direction(rtl);
            // A logical neighbor may be separated by other text after Parley's BiDi reorder.
            let adjacent = if rtl {
                Some(visual_index + 1)
            } else {
                visual_index.checked_sub(1)
            };
            let mut split = previous_visual.is_some() && previous_visual != adjacent;
            let mut pen = if rtl { right } else { left };
            for cluster in run.clusters() {
                let mut range = cluster.text_range();
                if let Some(map) = map {
                    range = map.source_range(range);
                }
                let advance = cluster.advance();
                let next = if rtl { pen - advance } else { pen + advance };
                let edges = [pen, next].map(|x| origin.x + x / scale);
                range.start = range.start.max(spans.run.bytes.end);
                if let Some(cluster) = value
                    .get(range.clone())
                    .filter(|cluster| !cluster.is_empty())
                {
                    spans.fill_gap(output, value, range.start, &mut words);
                    if std::mem::take(&mut split) {
                        spans.split(output, direction);
                    }
                    spans.push(output, cluster, direction, edges, &mut words);
                    previous_visual = Some(visual_index);
                }
                pen = next;
            }
        }
        let end = if index + 1 == layout.len() {
            value.len()
        } else {
            let end = line.text_range().end;
            map.map_or(end, |map| map.source_byte(end))
        };
        spans.fill_gap(output, value, end, &mut words);
        byte = spans.run.bytes.end;
        output.push(spans.finish(line.break_reason() == BreakReason::Explicit));
    }
    if output.len() == first {
        let bounds = Rect::new(origin.x, origin.y, 0.0, origin.height);
        let mut spans = LineRuns::new(0, 0, bounds, direction(layout.is_rtl()));
        spans.fill_gap(output, value, value.len(), &mut words);
        output.push(spans.finish(false));
    }
}
