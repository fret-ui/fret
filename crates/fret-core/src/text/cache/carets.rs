use parley::layout::BreakReason;
use unicode_segmentation::UnicodeSegmentation;

use super::{CachedTextLayout, DisplayMap, NodeId, Rect, TextLayoutCache, UiTree};
use crate::text::geometry::EditGeometry;

/// One side of a source boundary in logical tree pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaretPlacement {
    line_index: usize,
    bounds: Rect,
    baseline: f32,
    caret: Rect,
}

impl CaretPlacement {
    /// Zero-based line in the mounted node.
    pub fn line_index(self) -> usize {
        self.line_index
    }

    /// Visual line extent including the caret's vertical span.
    pub fn bounds(self) -> Rect {
        self.bounds
    }

    /// Absolute baseline of the visual line.
    pub fn baseline(self) -> f32 {
        self.baseline
    }

    /// Insertion rectangle for this affinity.
    pub fn caret(self) -> Rect {
        self.caret
    }
}

// Visual runs can arrive in either byte order. Index their two logical
// edges by display byte, sharing one scratch buffer across mounted nodes.
#[derive(Clone, Copy, Default)]
pub(super) struct Edges {
    upstream: Option<Edge>,
    downstream: Option<Edge>,
}

#[derive(Clone, Copy)]
struct Edge {
    line: usize,
    x: f32,
}

impl Edge {
    fn placement(self, geometry: &EditGeometry, origin: [f32; 2]) -> Option<CaretPlacement> {
        let scale = geometry.layout.scale();
        let line = geometry.layout.get(self.line)?;
        let metrics = line.metrics();
        let caret = geometry.line_caret(metrics, self.x).translated(origin);
        let bounds = Rect::new(
            origin[0] + (metrics.inline_min_coord + metrics.offset) / scale,
            caret.y,
            metrics.advance / scale,
            caret.height,
        );
        Some(CaretPlacement {
            line_index: self.line,
            bounds,
            baseline: origin[1] + metrics.baseline / scale,
            caret,
        })
    }
}

impl CachedTextLayout {
    fn collect_edges(&self, edges: &mut Vec<Edges>) {
        edges.clear();
        edges.resize(self.layout.text_len() + 1, Edges::default());
        for (index, line) in self.layout.lines().enumerate() {
            let metrics = line.metrics();
            let mut run_x = metrics.inline_min_coord + metrics.offset;
            let range = line.text_range();
            let explicit = line.break_reason() == BreakReason::Explicit;
            if range.is_empty() {
                edges[range.start].downstream = Some(Edge {
                    line: index,
                    x: metrics.offset,
                });
            }
            for run in line.runs() {
                let mut x = run_x;
                for cluster in run.visual_clusters() {
                    let bytes = cluster.text_range();
                    let next = x + cluster.advance();
                    let (start, end) = if run.is_rtl() { (next, x) } else { (x, next) };
                    edges[bytes.start].downstream = Some(Edge {
                        line: index,
                        x: start,
                    });
                    // Only a soft wrap has two owners. After a hard break
                    // both affinities belong to the following logical line.
                    if !(explicit && bytes.end == range.end) {
                        edges[bytes.end].upstream = Some(Edge {
                            line: index,
                            x: end,
                        });
                    }
                    x = next;
                }
                run_x += run.advance();
            }
        }
    }

    fn visit_edges(
        &self,
        edges: &mut Vec<Edges>,
        content: Rect,
        origin: [f32; 2],
        mut visit: impl FnMut(usize, usize, CaretPlacement, CaretPlacement),
    ) -> Option<()> {
        self.collect_edges(edges);
        let geometry = self.edit_geometry(content);
        let (spaces, isolates) = match self.map.as_deref() {
            None => (None, None),
            Some(DisplayMap::Collapsed { spaces, isolates }) => (Some(spaces), isolates.as_ref()),
            Some(DisplayMap::Isolates(map)) => (None, Some(map)),
            Some(DisplayMap::Mask(_)) => return None,
        };
        let (mut space, mut isolate, mut units) = (0, 0, 0);
        for (byte, grapheme) in self
            .text
            .grapheme_indices(true)
            .chain([(self.text.len(), "")])
        {
            let display = spaces.map_or(byte, |map| map.advance_display(byte, &mut space));
            let [up, down] = isolates.map_or([display; 2], |map| {
                map.advance_display(display, &mut isolate)
            });
            let before = edges.get(up)?.upstream;
            let after = edges.get(down)?.downstream;
            visit(
                byte,
                units,
                before.or(after)?.placement(&geometry, origin)?,
                after.or(before)?.placement(&geometry, origin)?,
            );
            units += grapheme.encode_utf16().count();
        }
        Some(())
    }
}

impl TextLayoutCache {
    /// Visits UTF-8 and UTF-16 grapheme boundaries in source order, including
    /// the end, with upstream and downstream placement in tree coordinates.
    /// Masked, truncated, ellipsized or partially revealed nodes return
    /// `None` before the first callback.
    pub fn visit_grapheme_carets(
        &mut self,
        tree: &UiTree,
        id: NodeId,
        visit: impl FnMut(usize, usize, CaretPlacement, CaretPlacement),
    ) -> Option<()> {
        let source = tree.shaping_text_content(id)?;
        let presentation = tree.text_presentation(id);
        if presentation.is_masked()
            || (presentation.reveal_allowed()
                && tree
                    .text_layout_inputs(id)
                    .1
                    .reveal_limit(source.as_str())
                    .is_some())
        {
            return None;
        }
        let mut edges = std::mem::take(&mut self.caret_edges);
        let result = self.geometry(tree, id, false).and_then(|(entry, content)| {
            if tree.text_edit(id).is_none()
                && (entry
                    .style
                    .max_lines
                    .is_some_and(|limit| entry.layout.len() > limit.get() as usize)
                    || entry.style.text_overflow.is_ellipsis()
                        && entry.needs_ellipsis(entry.line_width.flatten()))
            {
                return None;
            }
            entry.visit_edges(
                &mut edges,
                content,
                entry.local_origin(tree, id, content),
                visit,
            )
        });
        self.entries.discard_transient();
        // Keep scratch across different-sized leaves, bounded by the
        // shared layout budget. A transient oversized scan releases it.
        if edges.capacity() * size_of::<Edges>() <= self.shared_budget / 8 {
            self.caret_edges = edges;
        }
        self.sync_entry_budget();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        NodeKind, NodeStyle,
        layout::{LayoutPass, ViewportMetrics},
        text::{Affinity, TextStyle, WhiteSpace},
    };

    #[test]
    fn scan_matches_editor_at_source_boundaries_and_long_line_samples() {
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(ttf_noto_sans::REGULAR);
        cache.register_font_bytes(font_test_data::NOTOSERIFHEBREW_AUTOHINT_METRICS);
        let long = "w".repeat(10_000);
        for (value, width, space) in [
            ("", 140., WhiteSpace::PreWrap),
            ("א\nב", 140., WhiteSpace::PreWrap),
            ("א\n", 140., WhiteSpace::PreWrap),
            ("ab אב cd", 140., WhiteSpace::PreWrap),
            ("a\r\nb\r\n", 140., WhiteSpace::PreWrap),
            ("one two three four five six", 48., WhiteSpace::PreWrap),
            ("  אב   example.com   abc   ", 180., WhiteSpace::Normal),
            ("   a    b     c  ", 16., WhiteSpace::Normal),
            ("👩‍💻🇺🇸🇯🇵e\u{301}", 180., WhiteSpace::PreWrap),
            (long.as_str(), 180., WhiteSpace::NoWrap),
        ] {
            let mut tree = UiTree::new();
            let node = tree.spawn(NodeKind::Text(value.into()), NodeStyle::default());
            tree.node_mut(node)
                .unwrap()
                .set_text_style(Some(TextStyle::default().with(|s| s.white_space = space)))
                .unwrap();
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([width, 480.])).with_text(&mut cache, 1.5),
            );
            let (entry, content) = cache.geometry(&tree, node, false).unwrap();
            let geometry = entry.edit_geometry(content);
            let origin = entry.local_origin(&tree, node, content);
            let mut count = 0;
            let mut previous = None;
            cache
                .visit_grapheme_carets(&tree, node, |byte, units, up, down| {
                    count += 1;
                    if value.len() == long.len() {
                        assert_eq!(byte, count - 1);
                        assert_eq!(units, byte);
                        assert_eq!(down.line_index(), 0);
                        if let Some(x) = previous {
                            assert!(down.caret().x > x);
                        }
                        previous = Some(down.caret().x);
                        if ![0, 1, 4999, 9999, 10000].contains(&byte) {
                            return;
                        }
                    } else {
                        assert_eq!(units, value[..byte].encode_utf16().count());
                    }
                    let sel =
                        geometry.selection([byte; 2], [Affinity::Upstream, Affinity::Downstream]);
                    for (cursor, stop) in [(sel.anchor(), up), (sel.focus(), down)] {
                        assert_eq!(
                            stop.caret(),
                            geometry.caret_rect(cursor).translated(origin),
                            "{byte} {cursor:?} {space:?}"
                        );
                    }
                })
                .unwrap();
            assert_eq!(count, value.graphemes(true).count() + 1);
        }
    }
}
