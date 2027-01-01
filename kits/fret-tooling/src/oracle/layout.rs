use std::collections::BTreeMap;

use fret_core::{
    EventKind, FocusMode, NodeId, NodeKind, NodeStyle, PointerFilter, UiTree,
    layout::{Display, DisplayMode, Length, Overflow},
    runtime::AxisSizing,
    semantics::{SemanticsActions, SemanticsFlags, SemanticsRole},
    text::{FullTextMetrics, TextContent, TextLayoutCache, TextOverflow},
};
use fret_data::{DataStore, UiBlueprint, runtime::MountedBundle};
use fret_render::Rect;

use super::{
    CoverageLimit, Measurements, OracleFinding, OracleStatus, OracleVerdict, truncation,
    valid_bounds,
};
use crate::RelatedSpan;

const TOLERANCE: f32 = 0.01;

/// Existing callers differ in whether an empty layout-only box needs an extent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutPolicy {
    /// Inspect public preview content while permitting empty layout-only boxes.
    Preview,
    /// Require extents for all inspected boxes, including layout-only nodes.
    AllBoxes,
}

/// Geometry or text condition detected by a layout check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutIssueKind {
    /// Missing or invalid layout bounds.
    InvalidRect,
    /// Expected horizontal extent is zero.
    ZeroWidth,
    /// Expected vertical extent is zero.
    ZeroHeight,
    /// A clipping ancestor cuts into the child box.
    ChildOverflow {
        /// Ancestor imposing the clip.
        container: NodeId,
    },
    /// Shaped content exceeds its box or line limit.
    TextTruncation,
    /// Child corner does not follow the parent’s rounded contour.
    ConcentricRadius {
        /// Parent supplying the outer corner radius.
        container: NodeId,
    },
}

/// Layout defect paired with its reportable evidence.
#[derive(Debug)]
pub struct LayoutIssue {
    pub(crate) node: NodeId,
    pub(crate) kind: LayoutIssueKind,
    pub(crate) finding: OracleFinding,
}

impl LayoutIssue {
    /// Affected node in the inspected tree.
    pub fn node(&self) -> NodeId {
        self.node
    }

    /// Geometry or text rule that was violated.
    pub fn kind(&self) -> LayoutIssueKind {
        self.kind
    }

    /// Diagnostic evidence and source locations for this issue.
    pub fn finding(&self) -> &OracleFinding {
        &self.finding
    }

    /// Takes ownership of the finding.
    pub fn into_finding(self) -> OracleFinding {
        self.finding
    }
}

/// Position of a visited node in the inspected surface.
#[derive(Debug, Clone, Copy)]
pub enum LayoutPosition {
    /// Main surface root.
    Root,
    /// Layer root identified by its layer index.
    Layer(usize),
    /// Ordinary child in traversal order.
    Child {
        /// Node containing the child.
        parent: NodeId,
        /// Zero-based position excluding layer roots.
        index: usize,
    },
}

/// Position and geometry recorded for a visited node.
#[derive(Debug)]
pub struct LayoutNode {
    node: NodeId,
    position: LayoutPosition,
    bounds: Option<Rect>,
}

impl LayoutNode {
    /// Identity in the retained tree.
    pub fn node(&self) -> NodeId {
        self.node
    }

    /// Root, layer or parent-relative location.
    pub fn position(&self) -> LayoutPosition {
        self.position
    }

    /// Visual bounds or layout fallback when available.
    pub fn bounds(&self) -> Option<Rect> {
        self.bounds
    }
}

/// Results of traversing the surface and its active layers.
#[derive(Debug, Default)]
pub struct LayoutInspection {
    nodes: Vec<LayoutNode>,
    issues: Vec<LayoutIssue>,
    text_scale: Option<OracleFinding>,
}

impl LayoutInspection {
    /// Extracts the reported defects in traversal order.
    pub fn into_issues(self) -> Vec<LayoutIssue> {
        self.issues
    }

    /// Visited nodes and their observed bounds.
    pub fn nodes(&self) -> &[LayoutNode] {
        &self.nodes
    }

    /// Detected geometry and text problems.
    pub fn issues(&self) -> &[LayoutIssue] {
        &self.issues
    }

    /// Coverage finding when text does not respond to scaling.
    pub fn text_scale(&self) -> Option<&OracleFinding> {
        self.text_scale.as_ref()
    }

    /// Returns `(nodes, issues, text_scale)` without cloning.
    pub fn into_parts(self) -> (Vec<LayoutNode>, Vec<LayoutIssue>, Option<OracleFinding>) {
        (self.nodes, self.issues, self.text_scale)
    }
}

/// Retained source metadata is optional for surfaces created directly in Rust.
#[derive(Debug, Clone, Copy)]
pub struct LayoutSource<'a> {
    pub(crate) store: &'a DataStore,
    pub(crate) mount: &'a MountedBundle,
    pub(crate) blueprint: Option<&'a UiBlueprint>,
    pub(crate) uri: &'a str,
}

impl<'a> LayoutSource<'a> {
    /// Links a mount to its backing store and fallback document URI.
    pub fn new(
        store: &'a DataStore,
        mount: &'a MountedBundle,
        blueprint: Option<&'a UiBlueprint>,
        uri: &'a str,
    ) -> Self {
        Self {
            store,
            mount,
            blueprint,
            uri,
        }
    }

    /// Bindings associated with the presented surface.
    pub fn store(&self) -> &'a DataStore {
        self.store
    }

    /// Mount linking retained nodes to their authored sources.
    pub fn mount(&self) -> &'a MountedBundle {
        self.mount
    }

    /// Used to resolve the source URI of imported spans.
    pub fn blueprint(&self) -> Option<&'a UiBlueprint> {
        self.blueprint
    }

    /// Fallback document URI for source locations.
    pub fn uri(&self) -> &'a str {
        self.uri
    }
}

impl LayoutSource<'_> {
    pub(super) fn related(
        self,
        node: NodeId,
        property: Option<&str>,
        message: &str,
        file_uris: &BTreeMap<u32, &str>,
    ) -> Option<RelatedSpan> {
        let span = property
            .and_then(|prop| self.mount.property_source(node, prop))
            .or_else(|| self.mount.source_span(node))?;
        let snapshot = self
            .blueprint
            .and_then(|blueprint| blueprint.source_snapshot(span.file_id));
        let uri = file_uris
            .get(&span.file_id)
            .copied()
            .or_else(|| snapshot?.uri().map(|uri| uri.as_str()))
            .or_else(|| (span.file_id == 0).then_some(self.uri))?;
        Some(RelatedSpan::at(snapshot, span, uri, message))
    }
}

/// Presented surface, text resources and policy for layout inspection.
#[derive(Debug)]
pub struct LayoutInput<'a> {
    tree: &'a UiTree,
    root: NodeId,
    source: Option<LayoutSource<'a>>,
    text: &'a mut TextLayoutCache,
    text_scale: f32,
    policy: LayoutPolicy,
}

impl<'a> LayoutInput<'a> {
    /// Inspects a surface at unit text scale without source mappings.
    pub fn new(
        tree: &'a UiTree,
        root: NodeId,
        text: &'a mut TextLayoutCache,
        policy: LayoutPolicy,
    ) -> Self {
        Self {
            tree,
            root,
            source: None,
            text,
            text_scale: 1.0,
            policy,
        }
    }

    /// Sets the source mapping for diagnostics when backed by a blueprint.
    pub fn with_source(mut self, source: Option<LayoutSource<'a>>) -> Self {
        self.source = source;
        self
    }

    /// Sets the root text scale relative to the fixture's unscaled root font.
    pub fn with_text_scale(mut self, text_scale: f32) -> Self {
        self.text_scale = text_scale;
        self
    }

    /// Retained tree to inspect.
    pub fn tree(&self) -> &'a UiTree {
        self.tree
    }

    /// Root identifying the surface and its layers.
    pub fn root(&self) -> NodeId {
        self.root
    }

    /// Source mapping for diagnostics when backed by a blueprint.
    pub fn source(&self) -> Option<LayoutSource<'a>> {
        self.source
    }

    /// Cache used to measure shaped text.
    pub fn text(&self) -> &TextLayoutCache {
        self.text
    }

    /// Root text scale relative to the fixture's unscaled root font.
    pub fn text_scale(&self) -> f32 {
        self.text_scale
    }

    /// Rules governing visibility and required box extents.
    pub fn policy(&self) -> LayoutPolicy {
        self.policy
    }
}

#[derive(Clone, Copy)]
struct Visit {
    node: NodeId,
    position: LayoutPosition,
    clip_depth: usize,
    intentional_zero: [bool; 2],
    alert: bool,
    inspect: bool,
}

#[derive(Clone, Copy)]
struct Clip {
    node: NodeId,
    bounds: Rect,
    axes: [bool; 2],
    intentional: [bool; 2],
    surface: bool,
}

/// Traverses the surface and reports box, clipping and text issues.
pub fn inspect_layout(input: LayoutInput<'_>) -> LayoutInspection {
    inspect_layout_with_file_uris(input, None, &BTreeMap::new())
}

/// Includes the actual surface edge in overflow checks, independent of the root box size.
pub fn inspect_layout_in_viewport(input: LayoutInput<'_>, viewport: Rect) -> LayoutInspection {
    inspect_layout_with_file_uris(input, Some(viewport), &BTreeMap::new())
}

/// Uses physical URIs for package-compiled source snapshots.
pub fn inspect_layout_with_file_uris(
    input: LayoutInput<'_>,
    viewport: Option<Rect>,
    file_uris: &BTreeMap<u32, &str>,
) -> LayoutInspection {
    let LayoutInput {
        tree,
        root,
        source,
        text,
        text_scale,
        policy,
    } = input;
    let surface_clip = viewport
        .or_else(|| (text_scale == 2.0).then(|| tree.bounds(root)).flatten())
        .filter(|rect| valid_bounds(*rect))
        .map(|bounds| Clip {
            node: root,
            bounds,
            axes: [true; 2],
            intentional: [false; 2],
            surface: viewport.is_some(),
        });
    let visit = |node, position| Visit {
        node,
        position,
        clip_depth: usize::from(surface_clip.is_some()),
        intentional_zero: [false; 2],
        alert: false,
        inspect: true,
    };
    let mut pending: Vec<_> = tree
        .surface_layers(root)
        .enumerate()
        .map(|(index, layer)| visit(layer.root, LayoutPosition::Layer(index)))
        .collect();
    pending.reverse();
    pending.push(visit(root, LayoutPosition::Root));
    let mut clips: Vec<_> = surface_clip.into_iter().collect();
    let mut result = LayoutInspection::default();
    let mut candidates = Vec::new();
    let (mut scalable, mut fixed) = (0, 0);
    while let Some(Visit {
        node,
        position,
        clip_depth,
        intentional_zero,
        alert,
        inspect,
    }) = pending.pop()
    {
        clips.truncate(clip_depth);
        let flags = tree.semantic_flags(node);
        if !tree.eligibility(node).is_painted()
            || policy == LayoutPolicy::Preview
                && flags.intersects(SemanticsFlags::AGENT_HIDDEN | SemanticsFlags::DEBUG_OVERLAY)
        {
            continue;
        }
        let Some(style) = tree.style(node) else {
            continue;
        };
        let role = tree.authored_semantics(node).map(|semantic| semantic.role);
        let alert = alert || role == Some(SemanticsRole::Alert);
        let reveals = [style.reveal_width, style.reveal_height];
        let inspect = inspect && style.opacity > 0.0 && !reveals.contains(&Some(0.0));
        if !inspect && policy == LayoutPolicy::AllBoxes {
            continue;
        }
        let bounds = tree.visual_bounds(node).or_else(|| tree.bounds(node));
        result.nodes.push(LayoutNode {
            node,
            position,
            bounds,
        });
        let axes = tree.clip_axes(node);
        let scroll = tree.scroll_axes(node);
        let intentional = std::array::from_fn(|axis| scroll[axis] || reveals[axis].is_some());
        let mut zero_axes = intentional_zero;
        // Contents still participates in traversal. Missing geometry on an ordinary
        // box remains an InvalidRect finding.
        let boxless_contents = (style.display == Display::Contents
            || style.display_mode == DisplayMode::Contents)
            && tree.layout_box_model(node).is_none();
        if inspect && !boxless_contents {
            let mut issue = |kind, measurements, overflow_px| {
                let mut issue = layout_issue(tree, source, node, kind, measurements, file_uris);
                issue.finding.overflow_px = overflow_px;
                result.issues.push(issue);
            };
            if let Some(rect) = bounds.filter(|rect| valid_bounds(*rect)) {
                let local = tree.local_bounds(node).unwrap_or(rect);
                let collapsed = [local.width <= 0.0, local.height <= 0.0];
                let dimensions = [(style.w, style.width), (style.h, style.height)];
                let tag = source.and_then(|source| source.mount.tag(node));
                let kind = tree.kind(node);
                let content = tree.text_content(node);
                let secret = flags.contains(SemanticsFlags::SECRET);
                let empty_label = content.is_some_and(|text| {
                    secret || matches!(text, TextContent::Plain(value) if value.trim().is_empty())
                }) && tree.text_edit(node).is_none();
                // A decorative host projection can have no extent, such as
                // the guide slot on a depth-zero outliner row.
                let passive_host_slot_wrapper = style.pointer_filter == PointerFilter::IgnoreTree
                    && style.background.a == 0.0
                    && tree.children(node).iter().all(|&child| {
                        source.is_some_and(|source| source.mount.tag(child) == Some("host_slot"))
                    });
                let expects_size = policy == LayoutPolicy::AllBoxes
                    || !empty_label
                        && (!matches!(kind, Some(NodeKind::Box))
                            || tag.is_some_and(|tag| {
                                tag != "host_slot"
                                    && !tree.children(node).is_empty()
                                    && !passive_host_slot_wrapper
                            }));
                let target = collapsed.contains(&true) && interactive(tree, node);
                for (axis, kind) in [LayoutIssueKind::ZeroWidth, LayoutIssueKind::ZeroHeight]
                    .into_iter()
                    .enumerate()
                {
                    zero_axes[axis] = collapsed[axis]
                        && (intentional_zero[axis] || explicit_zero(dimensions[axis]));
                    if collapsed[axis] && (target || expects_size && !zero_axes[axis]) {
                        issue(kind, Measurements::Geometry { bounds, clip: None }, None);
                    }
                }
                if !collapsed.contains(&true) {
                    if let Some((clip, overflow_px)) = clipping_ancestor(rect, &clips)
                        .filter(|(clip, _)| clip.surface || clip.node != node)
                    {
                        issue(
                            LayoutIssueKind::ChildOverflow {
                                container: clip.node,
                            },
                            Measurements::Geometry {
                                bounds,
                                clip: Some(clip.bounds),
                            },
                            Some(overflow_px),
                        );
                    }
                    if let LayoutPosition::Child { parent, .. } = position
                        && let Some(measurements) =
                            concentric_radius(tree, parent, &style, tree.bounds(node))
                    {
                        issue(
                            LayoutIssueKind::ConcentricRadius { container: parent },
                            measurements,
                            None,
                        );
                    }
                    if !secret
                        && !reveals.into_iter().flatten().any(|ratio| ratio < 1.0)
                        && let Some(content) = content
                        && !content.as_str().trim().is_empty()
                    {
                        let rem = matches!(tree.effective_font_size(node), Some(Length::Rem(size)) if size > 0.0);
                        if rem {
                            scalable += 1;
                        } else {
                            fixed += 1;
                        }
                        let requires_full_text = alert || text_scale == 2.0 && rem;
                        if !tree
                            .text_edit(node)
                            .is_some_and(|edit| edit.config().is_some() || edit.is_editing())
                            && let Some(metrics) = text.full_text_metrics(tree, node)
                        {
                            if let Some(measurements) = text_loss(
                                tree,
                                text,
                                node,
                                &style,
                                requires_full_text,
                                metrics,
                                &clips,
                            ) {
                                issue(LayoutIssueKind::TextTruncation, measurements, None);
                            }
                            if truncation::candidate(tree, node, metrics)
                                && intersects_clips(rect, &clips)
                            {
                                candidates.push((node, metrics));
                            }
                        }
                    }
                }
            } else {
                issue(
                    LayoutIssueKind::InvalidRect,
                    Measurements::Geometry {
                        bounds: None,
                        clip: None,
                    },
                    None,
                );
            }
        }
        let inspect = inspect && !(0..2).any(|axis| axes[axis] && zero_axes[axis]);
        if axes.contains(&true)
            && let Some(boxes) = tree.box_model(node)
        {
            clips.push(Clip {
                node,
                bounds: boxes.padding(),
                axes,
                intentional,
                surface: false,
            });
        }
        let first = pending.len();
        pending.extend(
            tree.children(node)
                .iter()
                .copied()
                .filter(|&child| !tree.layers().is_layer_root(child))
                .enumerate()
                .map(|(index, child)| Visit {
                    node: child,
                    position: LayoutPosition::Child {
                        parent: node,
                        index,
                    },
                    clip_depth: clips.len(),
                    intentional_zero: zero_axes,
                    alert,
                    inspect,
                }),
        );
        pending[first..].reverse();
    }
    if candidates.len() > 1 {
        result.issues.extend(truncation::collisions(
            tree, root, text, source, file_uris, candidates,
        ));
    }
    if text_scale > 1.0 && fixed > 0 && scalable == 0 {
        result.text_scale = Some(
            OracleFinding::new(
                "non-scalable-px-font-token",
                OracleVerdict::NeedsReview,
                OracleStatus::Measured,
                "All sampled text uses fixed font sizes at the requested root text scale",
                Measurements::TextScale {
                    factor: text_scale,
                    scalable,
                    fixed,
                },
            )
            .limited(CoverageLimit::NonScalablePxFonts),
        );
    }
    result
}

fn layout_issue(
    tree: &UiTree,
    source: Option<LayoutSource<'_>>,
    node: NodeId,
    kind: LayoutIssueKind,
    measurements: Measurements,
    file_uris: &BTreeMap<u32, &str>,
) -> LayoutIssue {
    use LayoutIssueKind::*;
    let (rule, message, property, container, status) = match kind {
        InvalidRect => (
            "invalid_rect",
            "the node has missing or invalid geometry",
            None,
            None,
            OracleStatus::Enforced,
        ),
        ZeroWidth => (
            "zero_width",
            "the node has no layout extent on this axis",
            Some("width"),
            None,
            OracleStatus::Enforced,
        ),
        ZeroHeight => (
            "zero_height",
            "the node has no layout extent on this axis",
            Some("height"),
            None,
            OracleStatus::Enforced,
        ),
        ChildOverflow { container } => (
            "clipped_child",
            "node exceeds the clipping box",
            None,
            Some(container),
            OracleStatus::Enforced,
        ),
        TextTruncation if matches!(&measurements, Measurements::Text { measured, available, .. } if measured[1] > available[1] + TOLERANCE) => {
            (
                "truncated_text",
                "shaped text exceeds the available box height",
                Some("height"),
                None,
                OracleStatus::Enforced,
            )
        }
        TextTruncation => (
            "truncated_text",
            "shaped text exceeds the content box or line limit",
            Some("text-overflow"),
            None,
            OracleStatus::Enforced,
        ),
        ConcentricRadius { container } => (
            "FRT-RT-006",
            "child corner does not fit the rounded parent contour",
            Some("radius"),
            Some(container),
            OracleStatus::Measured,
        ),
    };
    let exiting = matches!(kind, ChildOverflow { container }
        if tree.is_exiting_subtree(node) || tree.is_exiting_subtree(container));
    let mut finding = OracleFinding::new(
        rule,
        if exiting {
            OracleVerdict::NeedsReview
        } else {
            OracleVerdict::Fail
        },
        status,
        if exiting {
            "Clipping on an unsettled exiting branch is not a settled layout result"
        } else {
            message
        },
        measurements,
    )
    .at(tree, node);
    if exiting {
        finding.coverage_limit = Some(CoverageLimit::UnsettledMotion);
    }
    if let Some(source) = source {
        finding
            .related_spans
            .extend(source.related(node, property, "Inspected node", file_uris));
        if let Some(container) = container {
            finding.related_spans.extend(source.related(
                container,
                Some("clip-children"),
                "Clipping container",
                file_uris,
            ));
        }
    }
    LayoutIssue {
        node,
        kind,
        finding,
    }
}

fn explicit_zero((size, length): (Option<AxisSizing>, Length)) -> bool {
    let length = match size {
        Some(AxisSizing::Length(value)) => value,
        Some(_) => return false,
        None => length,
    };
    matches!(
        length,
        Length::Px(0.0)
            | Length::Percent(0.0)
            | Length::Rem(0.0)
            | Length::Vw(0.0)
            | Length::Vh(0.0)
            | Length::Vmin(0.0)
            | Length::Vmax(0.0)
    )
}

fn edges(rect: Rect) -> [[f32; 2]; 2] {
    [
        [rect.x, rect.x + rect.width],
        [rect.y, rect.y + rect.height],
    ]
}

fn clipping_ancestor(rect: Rect, clips: &[Clip]) -> Option<(Clip, [f32; 4])> {
    let mut visible = edges(rect);
    for &clip in clips.iter().rev() {
        let bounds = edges(clip.bounds);
        for axis in 0..2 {
            if clip.axes[axis] && clip.intentional[axis] {
                visible[axis][0] = visible[axis][0].max(bounds[axis][0]);
                visible[axis][1] = visible[axis][1].min(bounds[axis][1]);
                if visible[axis][0] >= visible[axis][1] {
                    return None;
                }
            }
        }
        let overflow = std::array::from_fn(|edge| {
            let axis = edge % 2;
            if !clip.axes[axis] || clip.intentional[axis] {
                0.0
            } else if edge < 2 {
                (bounds[axis][0] - visible[axis][0]).max(0.0)
            } else {
                (visible[axis][1] - bounds[axis][1]).max(0.0)
            }
        });
        if overflow.into_iter().any(|excess| excess > TOLERANCE) {
            return Some((clip, overflow));
        }
    }
    None
}

fn concentric_radius(
    tree: &UiTree,
    parent: NodeId,
    child: &NodeStyle,
    child_bounds: Option<Rect>,
) -> Option<Measurements> {
    // A transparent label or layout wrapper has no painted corner to compare.
    if child.background.a <= 0.0
        && child.border_color.a <= 0.0
        && child
            .decoration
            .as_ref()
            .is_none_or(|d| d.gradient.is_none())
    {
        return None;
    }
    let parent_style = tree.style(parent)?;
    if tree.clip_axes(parent) != [true; 2] {
        return None;
    }
    let bounds = tree.bounds(parent)?;
    let child_bounds = child_bounds?;
    let limits = |style: &NodeStyle, bounds: Rect| {
        let c = style.corners;
        let limit = bounds.width.min(bounds.height) * 0.5;
        [c.top_left, c.top_right, c.bottom_right, c.bottom_left]
            .map(|corner| corner.clamp(0.0, limit))
    };
    let parents = limits(&parent_style, bounds);
    let children = limits(child, child_bounds);
    // Local bounds are in the layout surface coordinate space, before visual transforms.
    let inset = [
        child_bounds.x - bounds.x,
        (bounds.x + bounds.width) - (child_bounds.x + child_bounds.width),
        child_bounds.y - bounds.y,
        (bounds.y + bounds.height) - (child_bounds.y + child_bounds.height),
    ];
    for (corner, (horizontal, vertical)) in [(0, 2), (1, 2), (1, 3), (0, 3)].into_iter().enumerate()
    {
        let outer = parents[corner];
        let inner = children[corner];
        let offsets = [inset[horizontal], inset[vertical]].map(|value| value.max(0.0));
        if offsets[0].max(offsets[1]) >= outer {
            continue;
        }
        let inset = offsets[0].min(offsets[1]);
        let child_limit = child_bounds.width.min(child_bounds.height) * 0.5;
        let child_is_pill = child_limit > TOLERANCE && inner >= child_limit - TOLERANCE;
        let flush_square = inner == 0.0 && inset <= TOLERANCE;
        let max_radius = (outer - inset).max(0.0);
        if outer > 0.0 && !child_is_pill && (inner > max_radius + TOLERANCE || flush_square) {
            return Some(Measurements::ConcentricRadius {
                outer,
                inner,
                inset,
                corner,
            });
        }
    }
    None
}

fn intersects_clips(rect: Rect, clips: &[Clip]) -> bool {
    let mut visible = edges(rect);
    for clip in clips {
        for (axis, [lo, hi]) in edges(clip.bounds).into_iter().enumerate() {
            if clip.axes[axis] {
                visible[axis][0] = visible[axis][0].max(lo);
                visible[axis][1] = visible[axis][1].min(hi);
            }
        }
    }
    visible.iter().all(|[lo, hi]| lo < hi)
}

pub(super) fn interactive(tree: &UiTree, node: NodeId) -> bool {
    matches!(tree.focus_mode(node), FocusMode::All | FocusMode::Click)
        || tree.has_drop_target(node)
        || [
            EventKind::Click,
            EventKind::named("press"),
            EventKind::named("activate"),
            EventKind::named("tap"),
            EventKind::PointerDown,
            EventKind::PointerUp,
            EventKind::DoubleClick,
            EventKind::Drop,
        ]
        .iter()
        .any(|event| tree.has_node_event(node, event))
        || matches!(
            tree.kind(node),
            Some(NodeKind::Viewport {
                interactive: true,
                ..
            })
        )
        || tree.semantic_node(node).is_some_and(|semantic| {
            semantic.actions.intersects(
                SemanticsActions::ACTIVATE
                    | SemanticsActions::EDIT_TEXT
                    | SemanticsActions::SET_VALUE
                    | SemanticsActions::INCREMENT
                    | SemanticsActions::DECREMENT,
            ) || matches!(
                semantic.role,
                SemanticsRole::Button
                    | SemanticsRole::CheckBox
                    | SemanticsRole::RadioButton
                    | SemanticsRole::Switch
                    | SemanticsRole::Link
                    | SemanticsRole::Tab
                    | SemanticsRole::Option
                    | SemanticsRole::TreeItem
                    | SemanticsRole::MenuItem
                    | SemanticsRole::MenuItemCheckBox
                    | SemanticsRole::MenuItemRadio
            )
        })
}

fn text_loss(
    tree: &UiTree,
    text: &mut TextLayoutCache,
    node: NodeId,
    style: &NodeStyle,
    requires_full_text: bool,
    metrics: FullTextMetrics,
    clips: &[Clip],
) -> Option<Measurements> {
    let bounds = tree.content_bounds(node)?;
    let mut available = [bounds.width, bounds.height];
    let mut ancestor_clipped_y = false;
    // Map ancestor surface-space clip height into the node's local coordinate space
    // so scaled ancestors/nodes compare text height and clip height in the same space.
    let local_y_vector =
        tree.bounds(node)
            .zip(tree.world_homography(node))
            .and_then(|(outer, homography)| {
                let dx = bounds.x - outer.x;
                let dy = bounds.y - outer.y;
                let delta = bounds.height.max(metrics.size()[1]).max(1.0);
                let cx = dx + bounds.width * 0.5;
                let top = homography.point([cx, dy])?;
                let bot = homography.point([cx, dy + delta])?;
                Some([
                    (bot[0] - top[0]).abs() / delta,
                    (bot[1] - top[1]).abs() / delta,
                ])
            });
    let [rot_x_scale, y_scale] = local_y_vector.unwrap_or([0.0, 1.0]);
    if y_scale.is_finite() && y_scale > 1e-6 {
        for clip in clips.iter().rev() {
            if !clip.axes[1] {
                continue;
            }
            if clip.intentional[1] {
                break;
            }
            let clip_h = clip.bounds.height / y_scale;
            if !clip.surface && clip_h <= available[1] + TOLERANCE {
                ancestor_clipped_y = true;
            }
            available[1] = available[1].min(clip_h);
        }
    } else if rot_x_scale.is_finite() && rot_x_scale > 1e-6 {
        for clip in clips.iter().rev() {
            if !clip.axes[0] {
                continue;
            }
            if clip.intentional[0] {
                break;
            }
            let clip_h = clip.bounds.width / rot_x_scale;
            if !clip.surface && clip_h <= available[1] + TOLERANCE {
                ancestor_clipped_y = true;
            }
            available[1] = available[1].min(clip_h);
        }
    }
    let lines = metrics
        .max_lines()
        .filter(|_| tree.text_edit(node).is_none())
        .map(|limit| [metrics.lines(), limit]);
    // Inline elision never grants permission to cut through a displayed line vertically,
    // while an explicit leaf `overflow: .clip` without elision or tighter ancestor clipping
    // remains an intentional overflow policy.
    let elide = !requires_full_text && metrics.overflow() != TextOverflow::Clip;
    let height = if elide {
        text.display_block_height(tree, node)
            .unwrap_or(metrics.size()[1])
    } else {
        metrics.size()[1]
    };
    let vertical_loss = height > available[1] + TOLERANCE
        && (requires_full_text
            || ancestor_clipped_y
            || (elide && lines.is_some())
            || (!elide && style.overflow_y == Overflow::Visible));
    (vertical_loss
        || !elide
            && (lines.is_some_and(|[actual, limit]| actual > limit)
                || (requires_full_text || style.overflow_x == Overflow::Visible)
                    && metrics.size()[0] > available[0] + TOLERANCE))
        .then_some(Measurements::Text {
            available,
            measured: metrics.size(),
            lines,
            truncation_collision: None,
        })
}
