//! Match painted elision boundaries to the original shaped source clusters.
use std::collections::BTreeMap;

use fret_core::{
    NodeId, UiTree,
    paint::{PaintCache, extract_draw_list_unobserved, inspect_text_runs},
    semantics::SemanticsRole,
    text::{FullTextMetrics, TextDirection, TextLayoutCache, TextOverflow, grapheme_floor},
};
use fret_render::{DrawList, PositionedGlyph};

use super::{
    LayoutIssue, LayoutIssueKind, LayoutSource, Measurements, OracleFinding, OracleStatus,
    OracleVerdict, layout::interactive, presents_public_text,
};

pub(super) fn candidate(tree: &UiTree, node: NodeId, metrics: FullTextMetrics) -> bool {
    let capped = metrics.max_lines.is_some_and(|limit| metrics.lines > limit);
    let elided = metrics.overflow == TextOverflow::Ellipsis
        && tree
            .content_bounds(node)
            .is_some_and(|bounds| metrics.size[0] > bounds.width);
    (capped || elided)
        && metrics.overflow != TextOverflow::MiddleEllipsis
        && tree.text_edit(node).is_none()
        && !tree.is_exiting_subtree(node)
        && presents_public_text(tree, node)
        && tree
            .text_style(node)
            .is_none_or(|style| style.visible_chars.is_none() && style.visible_ratio.is_none())
}

// Semantic runs deliberately retain the *full* source. The marker pen in the
// display run gives the actual cut, including kerning, ligatures and fallback.
fn visible_text(
    tree: &UiTree,
    text: &mut TextLayoutCache,
    node: NodeId,
    metrics: FullTextMetrics,
    glyphs: &[PositionedGlyph],
) -> Option<String> {
    let full = tree.text_content(node)?.as_str();
    let count = metrics
        .max_lines
        .unwrap_or(metrics.lines)
        .min(metrics.lines);
    let width = tree.content_bounds(node)?.width;
    let (range, last_line) = {
        let mut lines = text.semantic_lines(tree, node);
        // Only prepend whole lines if they survived unchanged. In particular,
        // an overflowing earlier word does not imply a cut on the final line.
        for _ in 1..count {
            if lines.next()?.1.width > width + 0.01 {
                return None;
            }
        }
        lines.next()?
    };
    if metrics.overflow == TextOverflow::Clip {
        if last_line.width > width + 0.01 || range.end >= full.len() {
            return None;
        }
        return Some(full.get(..range.end)?.trim_end().to_owned());
    }
    if range.end == full.len() && last_line.width <= width {
        return None;
    }
    // Core accounts for fractional DPI tolerance in its own elision test.
    if text
        .visit_grapheme_carets(tree, node, |_, _, _, _| {})
        .is_some()
    {
        return None;
    }
    let runs = text.semantic_runs(tree, node)?;
    let mut line = runs.iter().filter(|run| run.line + 1 == count).peekable();
    let direction = line.peek()?.direction;
    let rtl = direction == TextDirection::Rtl;
    let last = glyphs.last()?;
    let start = if count > 1 {
        glyphs
            .iter()
            .rposition(|glyph| glyph.y < last.y - last_line.height * 0.5)?
            + 1
    } else {
        0
    };
    let painted = &glyphs[start..];
    let mut end = range.start;
    if painted.len() > 1 {
        // In RTL the marker precedes the retained glyphs in visual order.
        // Measure from the leading retained cluster's pen back to the cut.
        let advance = last.x - painted[usize::from(rtl)].x;
        let mut width = 0.0;
        let mut first = true;
        for run in line {
            if run.direction != direction {
                return None;
            }
            let mut byte = run.bytes.start;
            for (&length, &step) in run.lengths.iter().zip(&run.widths) {
                byte += usize::from(length);
                if !(rtl && first) {
                    width += step;
                }
                first = false;
                if (width - advance).abs() < 0.01 {
                    end = byte;
                }
            }
        }
        // Skip ambiguous geometry instead of guessing a character count.
        if end == range.start || grapheme_floor(full, end) != end {
            return None;
        }
    }
    Some(format!("{}…", full.get(..end)?))
}

fn item(tree: &UiTree, node: NodeId) -> bool {
    interactive(tree, node)
        || tree.semantic_node(node).is_some_and(|semantic| {
            matches!(
                semantic.role,
                SemanticsRole::ListItem | SemanticsRole::GridCell | SemanticsRole::Row
            )
        })
}

pub(super) fn collisions(
    tree: &UiTree,
    root: NodeId,
    text: &mut TextLayoutCache,
    source: Option<LayoutSource<'_>>,
    file_uris: &BTreeMap<u32, &str>,
    candidates: Vec<(NodeId, FullTextMetrics)>,
) -> Vec<LayoutIssue> {
    let scale = tree
        .surface_mapping(root)
        .map(|mapping| mapping.scale())
        .or_else(|| {
            let store = source?.store;
            let path = store.surface_environment_path(tree.id(), root, "$env.scale")?;
            Some(store.get(path)?.as_f64()? as f32)
        })
        .unwrap_or(1.0);
    let mut draw = DrawList::new();
    extract_draw_list_unobserved(tree, root, text, &mut PaintCache::new(), scale, &mut draw);
    let mut painted: BTreeMap<_, Vec<PositionedGlyph>> = candidates
        .iter()
        .map(|&(node, _)| (node, Vec::new()))
        .collect();
    inspect_text_runs(tree, root, text, &draw, scale, |node, run, _| {
        if let Some(glyphs) = painted.get_mut(&node)
            && run.stroke_width == 0.0
        {
            glyphs.extend_from_slice(run.glyphs);
        }
    });

    // Separate direct siblings from labels belonging to different controls.
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (node, metrics) in candidates {
        let glyphs = &painted[&node];
        if glyphs.is_empty() || tree.layers().is_layer_root(node) {
            continue;
        }
        let Some(parent) = tree.parent(node) else {
            continue;
        };
        let Some(visible) = visible_text(tree, text, node, metrics, glyphs) else {
            continue;
        };
        let Some(content) = tree.text_content(node) else {
            continue;
        };
        let full = content.as_str();
        if visible.is_empty() || visible == full {
            continue;
        }
        groups
            .entry((parent, false, visible.clone()))
            .or_default()
            .push((node, node, full));
        if let Some(owner) = std::iter::successors(Some(parent), |&id| tree.parent(id))
            .take_while(|&id| !tree.layers().is_layer_root(id) && id != root)
            .find(|&id| item(tree, id))
            && let Some(container) = tree.parent(owner)
        {
            groups
                .entry((container, true, visible))
                .or_default()
                .push((owner, node, full));
        }
    }
    let mut issues = Vec::new();
    for ((_, _, visible), labels) in groups {
        let (first_owner, node, first) = labels[0];
        if labels.iter().all(|&(owner, _, _)| owner == first_owner)
            || labels.iter().all(|&(_, _, full)| full == first)
        {
            continue;
        }
        let mut originals: Vec<_> = labels.iter().map(|&(_, _, full)| full.to_owned()).collect();
        originals.sort();
        originals.dedup();
        let mut finding = OracleFinding::new(
            "truncated_text",
            OracleVerdict::Fail,
            OracleStatus::Enforced,
            format!("Sibling labels {originals:?} truncate to the same visible text {visible:?}"),
            Measurements::SiblingTruncationCollision { visible, originals },
        )
        .at(tree, node);
        if let Some(source) = source {
            for (_, label, full) in labels {
                finding
                    .related_spans
                    .extend(source.related(label, None, full, file_uris));
            }
        }
        issues.push(LayoutIssue {
            node,
            kind: LayoutIssueKind::TextTruncation,
            finding,
        });
    }
    issues
}
