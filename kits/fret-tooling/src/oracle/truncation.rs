//! Match painted elision boundaries to Core's retained display clusters and clip visibility.
use fret_core::text::RevealLimit;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use fret_core::{
    NodeId, UiTree,
    layout::{Display, DisplayMode},
    paint::{PaintCache, extract_draw_list_unobserved, inspect_text_runs},
    semantics::SemanticsRole,
    text::{FullTextMetrics, TextLayoutCache, TextOverflow},
};
use fret_render::{
    DrawList, FontResolver,
    raster::{GlyphRaster, GlyphRasterizer, MAX_MASK_EXTENT},
};

use super::{
    LayoutIssue, LayoutIssueKind, LayoutSource, Measurements, OracleFinding, OracleStatus,
    OracleVerdict, SIBLING_TRUNCATION_COLLISION_RULE, SiblingTruncationCollision,
    descenders::{DrawCursor, GlyphPassKind},
    layout::interactive,
    presents_public_text,
};

pub(super) fn candidate(tree: &UiTree, node: NodeId, metrics: FullTextMetrics) -> bool {
    let capped = metrics.max_lines.is_some_and(|limit| metrics.lines > limit);
    let elided = metrics.overflow != TextOverflow::Clip
        && tree
            .content_bounds(node)
            .is_some_and(|bounds| metrics.size[0] > bounds.width);
    (capped || elided)
        && tree.text_edit(node).is_none()
        && !tree.is_exiting_subtree(node)
        && presents_public_text(tree, node)
        && tree
            .text_style(node)
            .is_none_or(|style| style.reveal == RevealLimit::All)
}

fn is_contents(tree: &UiTree, node: NodeId) -> bool {
    tree.style(node).is_some_and(|style| {
        style.display == Display::Contents || style.display_mode == DisplayMode::Contents
    }) && tree.layout_box_model(node).is_none()
}

/// Walks through `display: .contents` wrappers without crossing surface or layer boundaries.
fn effective_layout_parent(tree: &UiTree, root: NodeId, node: NodeId) -> Option<NodeId> {
    if node == root || tree.layers().is_layer_root(node) {
        return None;
    }
    let mut parent = tree.parent(node)?;
    while parent != root && !tree.layers().is_layer_root(parent) && is_contents(tree, parent) {
        let Some(next) = tree.parent(parent) else {
            break;
        };
        parent = next;
    }
    Some(parent)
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

    let candidate_nodes: BTreeSet<NodeId> = candidates.iter().map(|&(node, _)| node).collect();
    let mut has_primary_pass = BTreeSet::new();
    let mut visible_primary = BTreeSet::new();
    let mut visible_shadow = BTreeSet::new();
    let mut seen_runs = HashSet::new();
    let mut cursor = DrawCursor::default();
    let mut rasterizer = GlyphRasterizer::default();
    let mut image = Default::default();
    inspect_text_runs(tree, root, text, &draw, scale, |node, run, fonts| {
        let Some(pass) = cursor.advance_pass(&draw, &run) else {
            return;
        };
        if !candidate_nodes.contains(&node) {
            return;
        }
        let is_shadow = pass == GlyphPassKind::Shadow;
        if !is_shadow {
            has_primary_pass.insert(node);
            if visible_primary.contains(&node) {
                return;
            }
        } else if visible_primary.contains(&node) || visible_shadow.contains(&node) {
            return;
        }
        // Deduplicate shadow/stroke/fill passes over the same glyph slice while
        // permitting stroke-only passes (`stroke_width > 0` with transparent fill).
        if !seen_runs.insert((
            node,
            run.glyphs.as_ptr() as usize,
            is_shadow,
            run.stroke_width.to_bits(),
        )) {
            return;
        }
        let raster = run
            .affine()
            .and_then(|affine| GlyphRaster::screen(scale, affine))
            .unwrap_or(GlyphRaster {
                scale,
                zoom: 1.0,
                offset: [0.0; 2],
                snap: false,
            });
        for (index, &glyph) in run.glyphs.iter().enumerate() {
            if run
                .modulations
                .is_some_and(|modulations| modulations[index].color_scale[3] <= 0.0)
            {
                continue;
            }
            let mut glyph = glyph;
            glyph.x += run.offset[0];
            glyph.y += run.offset[1];
            let Some(placement) = raster.placement(glyph, run.stroke_width) else {
                continue;
            };
            let Some(font) = fonts.resolve_font(glyph.key.font_id) else {
                continue;
            };
            let Some(bitmap) = rasterizer
                .scale(draw.font_scope(), font, placement.variant, MAX_MASK_EXTENT)
                .and_then(|mut scaled| scaled.render_into(&mut image))
            else {
                continue;
            };
            let ink = placement.bounds(bitmap.bounds);
            if run.reaches_clip(ink) {
                if is_shadow {
                    visible_shadow.insert(node);
                } else {
                    visible_primary.insert(node);
                }
                break;
            }
        }
    });

    // Separate direct siblings from labels belonging to different controls.
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (node, metrics) in candidates {
        let painted_visible = visible_primary.contains(&node)
            || (!has_primary_pass.contains(&node) && visible_shadow.contains(&node));
        if !painted_visible || node == root || tree.layers().is_layer_root(node) {
            continue;
        }
        let Some(parent) = effective_layout_parent(tree, root, node) else {
            continue;
        };
        let Some(visible) = text.truncated_display_text(tree, node) else {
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
            .push((node, node, full, metrics));
        if let Some(owner) = std::iter::successors(tree.parent(node), |&id| {
            (!tree.layers().is_layer_root(id) && id != root)
                .then(|| tree.parent(id))
                .flatten()
        })
        .take_while(|&id| !tree.layers().is_layer_root(id) && id != root)
        .find(|&id| item(tree, id))
            && let Some(container) = effective_layout_parent(tree, root, owner)
        {
            groups
                .entry((container, true, visible))
                .or_default()
                .push((owner, node, full, metrics));
        }
    }
    let mut issues = Vec::new();
    for ((_, _, visible), labels) in groups {
        let (first_owner, node, first, primary_metrics) = labels[0];
        if labels.iter().all(|&(owner, _, _, _)| owner == first_owner)
            || labels.iter().all(|&(_, _, full, _)| full == first)
        {
            continue;
        }
        let mut originals: Vec<_> = labels
            .iter()
            .map(|&(_, _, full, _)| full.to_owned())
            .collect();
        originals.sort();
        originals.dedup();
        let available = tree
            .content_bounds(node)
            .map_or([0.0, 0.0], |bounds| [bounds.width, bounds.height]);
        let lines = primary_metrics
            .max_lines
            .filter(|_| tree.text_edit(node).is_none())
            .map(|limit| [primary_metrics.lines, limit]);
        let mut finding = OracleFinding::new(
            SIBLING_TRUNCATION_COLLISION_RULE,
            OracleVerdict::Fail,
            OracleStatus::Enforced,
            format!("Sibling labels {originals:?} truncate to the same visible text {visible:?}"),
            Measurements::Text {
                available,
                measured: primary_metrics.size,
                lines,
                truncation_collision: Some(SiblingTruncationCollision::new(visible, originals)),
            },
        )
        .at(tree, node);
        if let Some(source) = source {
            for (_, label, full, _) in labels {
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
