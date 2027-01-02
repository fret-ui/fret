use std::{
    iter::successors,
    sync::{Mutex, PoisonError},
};

use fret_core::{
    DirtyFlags, NodeId, UiTree, observe::InvalidationCause, semantics::SemanticsFlags,
};
use fret_data::DataStore;
use fret_render::{BatchBreakReason, Color, Rect};

use crate::{
    elements::is_subject,
    skin::{self, Panel},
    valid_rect,
};

/// Independent diagnostic layers enabled for the inspected surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct OverlayToggles {
    /// Outline the selected element's box regions.
    pub box_model: bool,
    /// Show clipping bounds and affected axes.
    pub clips: bool,
    /// Highlight recently invalidated nodes.
    pub dirty: bool,
    /// Visualize host-reported draw batch boundaries.
    pub batches: bool,
}

impl Default for OverlayToggles {
    fn default() -> Self {
        Self {
            box_model: true,
            clips: false,
            dirty: false,
            batches: false,
        }
    }
}

/// Host-provided location and cause of a renderer batch boundary.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BatchTrace {
    pub(crate) rect: Rect,
    pub(crate) instance_start: u32,
    pub(crate) reason: BatchBreakReason,
}

impl BatchTrace {
    /// Marks a renderer batch break and its affected bounds.
    pub const fn new(rect: Rect, instance_start: u32, reason: BatchBreakReason) -> Self {
        Self {
            rect,
            instance_start,
            reason,
        }
    }

    /// Logical bounds to highlight on the inspected surface.
    pub const fn rect(&self) -> Rect {
        self.rect
    }

    /// Index of the first instance in the new batch.
    pub const fn instance_start(&self) -> u32 {
        self.instance_start
    }

    /// Renderer state or ordering constraint that forced the break.
    pub const fn reason(&self) -> BatchBreakReason {
        self.reason
    }
}

/// Meaning of an overlay mark and any diagnostic evidence associated with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OverlayKind {
    /// Outer extent including the selected box's margins.
    Margin,
    /// Outer edge of the border box.
    Border,
    /// Padding region inside the border.
    Padding,
    /// Inner content area available to the element.
    Content,
    /// Overflow clipping boundary.
    Clip {
        /// Horizontal and vertical clipping flags, in that order.
        axes: [bool; 2],
    },
    /// Recent invalidations grouped by node.
    Dirty {
        /// Combined dirty categories from the grouped notifications.
        flags: DirtyFlags,
        /// Cause of the most recent notification in the group.
        last_cause: InvalidationCause,
        /// Number of invalidations represented by the mark.
        count: usize,
    },
    /// Boundary between renderer batches.
    Batch {
        /// Constraint that required a separate batch.
        reason: BatchBreakReason,
        /// First instance index following the break.
        instance_start: u32,
    },
}

impl OverlayKind {
    fn tint(self) -> &'static str {
        match self {
            Self::Margin => skin::MARGIN_COLOR,
            Self::Border => skin::BORDER_COLOR,
            Self::Padding => skin::PADDING_COLOR,
            Self::Content => skin::CONTENT_COLOR,
            Self::Clip { .. } => skin::CLIP_COLOR,
            Self::Dirty { .. } => skin::DIRTY_COLOR,
            Self::Batch { .. } => skin::BATCH_COLOR,
        }
    }
}

/// A mark in the inspected surface's logical coordinates, with its current skin tint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverlayDescriptor {
    pub(crate) node: Option<NodeId>,
    pub(crate) kind: OverlayKind,
    pub(crate) rect: Rect,
    pub(crate) color: Option<Color>,
}

impl OverlayDescriptor {
    /// Describes one overlay mark in logical coordinates.
    pub const fn new(
        node: Option<NodeId>,
        kind: OverlayKind,
        rect: Rect,
        color: Option<Color>,
    ) -> Self {
        Self {
            node,
            kind,
            rect,
            color,
        }
    }

    /// Subject node when the mark can be tied to one element.
    pub const fn node(&self) -> Option<NodeId> {
        self.node
    }

    /// Diagnostic category and associated details for this mark.
    pub const fn kind(&self) -> OverlayKind {
        self.kind
    }

    /// Bounds in logical coordinates of the inspected surface.
    pub const fn rect(&self) -> Rect {
        self.rect
    }

    /// Tint resolved from the current skin when available.
    pub const fn color(&self) -> Option<Color> {
        self.color
    }
}

#[derive(Default)]
struct OverlayScratch {
    dirty: Vec<(NodeId, u64, DirtyFlags, InvalidationCause)>,
}

#[derive(Default)]
pub(crate) struct Overlays {
    pub toggles: OverlayToggles,
    batches: Vec<BatchTrace>,
    scratch: Mutex<OverlayScratch>,
}

impl Overlays {
    pub fn set_toggles(&mut self, toggles: OverlayToggles) {
        self.toggles = toggles;
        if !toggles.batches {
            self.batches.clear();
        }
    }

    pub fn set_batches(&mut self, batches: impl IntoIterator<Item = BatchTrace>) {
        if self.toggles.batches {
            self.batches.clear();
            self.batches.extend(
                batches
                    .into_iter()
                    .filter(|mark| valid_rect(mark.rect))
                    .take(512),
            );
        }
    }

    pub fn hover_box_model(
        &self,
        tree: &UiTree,
        store: &DataStore,
        panel: &Panel,
        surface: NodeId,
        hovered: NodeId,
    ) -> Vec<OverlayDescriptor> {
        let Some(viewport) = tree.visual_bounds(surface).filter(|&rect| valid_rect(rect)) else {
            return Vec::new();
        };
        if !is_subject(tree, surface, hovered)
            || tree
                .semantic_flags(hovered)
                .contains(SemanticsFlags::HIDDEN)
        {
            return Vec::new();
        }
        let Some(boxes) = tree.box_model(hovered) else {
            return Vec::new();
        };
        let mut marks = Vec::with_capacity(4);
        let kinds = [
            OverlayKind::Margin,
            OverlayKind::Border,
            OverlayKind::Padding,
            OverlayKind::Content,
        ];
        for (kind, rect) in kinds.into_iter().zip(boxes.rects()) {
            if let Some(rect) = rect.intersection(viewport).filter(|&rect| valid_rect(rect)) {
                marks.push(OverlayDescriptor {
                    node: Some(hovered),
                    kind,
                    rect,
                    color: panel.tint(tree, store, kind.tint()),
                });
            }
        }
        marks
    }

    pub fn descriptors(
        &self,
        tree: &UiTree,
        store: &DataStore,
        panel: &Panel,
        surface: NodeId,
        selected: Option<NodeId>,
        collect_dirty: impl FnOnce(&mut Vec<(NodeId, u64, DirtyFlags, InvalidationCause)>),
    ) -> Vec<OverlayDescriptor> {
        let Some(viewport) = tree.visual_bounds(surface).filter(|&rect| valid_rect(rect)) else {
            return Vec::new();
        };
        let painted = |node| {
            is_subject(tree, surface, node)
                && !tree.semantic_flags(node).contains(SemanticsFlags::HIDDEN)
        };
        let mut marks = Vec::new();
        let mut mark = |node, kind: OverlayKind, rect: Rect| {
            if let Some(rect) = rect.intersection(viewport).filter(|&rect| valid_rect(rect)) {
                marks.push(OverlayDescriptor {
                    node,
                    kind,
                    rect,
                    color: panel.tint(tree, store, kind.tint()),
                });
            }
        };
        if self.toggles.dirty {
            let mut scratch = self.scratch.lock().unwrap_or_else(PoisonError::into_inner);
            scratch.dirty.clear();
            collect_dirty(&mut scratch.dirty);
            scratch
                .dirty
                .sort_unstable_by_key(|&(node, seq, _, _)| (node, seq));
            let mut cursor = 0;
            while cursor < scratch.dirty.len() {
                let (node, _, mut flags, mut last_cause) = scratch.dirty[cursor];
                let mut count = 1usize;
                cursor += 1;
                while cursor < scratch.dirty.len() && scratch.dirty[cursor].0 == node {
                    flags |= scratch.dirty[cursor].2;
                    last_cause = scratch.dirty[cursor].3;
                    count += 1;
                    cursor += 1;
                }
                if painted(node)
                    && let Some(rect) = tree.visual_bounds(node)
                {
                    mark(
                        Some(node),
                        OverlayKind::Dirty {
                            flags,
                            last_cause,
                            count,
                        },
                        rect,
                    );
                }
            }
        }
        for batch in &self.batches {
            mark(
                None,
                OverlayKind::Batch {
                    reason: batch.reason,
                    instance_start: batch.instance_start,
                },
                batch.rect,
            );
        }
        if let Some(selected) = selected.filter(|&node| painted(node)) {
            if self.toggles.clips {
                for node in successors(Some(selected), |&node| {
                    tree.parent(node)
                        .filter(|_| tree.layer_surface(node).is_none())
                }) {
                    let axes = tree.clip_axes(node);
                    if let Some(rect) = clip_bounds(tree, node, axes, viewport) {
                        mark(Some(node), OverlayKind::Clip { axes }, rect);
                    }
                    if node == surface {
                        break;
                    }
                }
            }
            if self.toggles.box_model
                && let Some(boxes) = tree.box_model(selected)
            {
                let kinds = [
                    OverlayKind::Margin,
                    OverlayKind::Border,
                    OverlayKind::Padding,
                    OverlayKind::Content,
                ];
                for (kind, rect) in kinds.into_iter().zip(boxes.rects()) {
                    mark(Some(selected), kind, rect);
                }
            }
        }
        marks
    }
}

fn clip_bounds(tree: &UiTree, node: NodeId, axes: [bool; 2], viewport: Rect) -> Option<Rect> {
    match axes {
        [false, false] => None,
        [true, true] => Some(tree.box_model(node)?.padding()),
        [x, y] => {
            let bounds = tree.local_bounds(node)?;
            let world = tree.world_homography(node)?;
            let visible = world.inverse()?.bounds(viewport)?;
            world.bounds(Rect::new(
                if x { 0.0 } else { visible.x },
                if y { 0.0 } else { visible.y },
                if x { bounds.width } else { visible.width },
                if y { bounds.height } else { visible.height },
            ))
        }
    }
}
