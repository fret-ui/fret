use fret_core::NodeId;
use fret_data::{
    ContainerAxisProof,
    patch::{PatchImpactReport, ReloadDecision},
};
use fret_render::{
    AlphaHitMask, BatchBreakReason, Color, DamageRegion, DrawCmd, DrawList, Homography2d, Rect,
};

use crate::BatchTrace;

/// Rendering, layout, memory, or reload evidence attached to a frame mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
#[repr(u8)]
pub enum FrameOverlayKind {
    /// Region requiring repaint in the subject frame.
    Damage,
    /// Start of a separate renderer batch.
    BatchBreak {
        /// State or ordering change that prevented batching.
        reason: BatchBreakReason,
        /// First instance index of the new batch.
        instance_start: u32,
    },
    /// Extent of a separately composited layer.
    IsolatedLayer,
    /// Container bounds with the axes proved available for sizing.
    Container(ContainerAxisProof),
    /// Region accepted by an alpha hit mask.
    AlphaHit,
    /// Memory attributed to a node, measured in bytes.
    NodeBytes(u32),
    /// Reload decision for a node tracked across revisions.
    Survivor(ReloadDecision),
}

impl FrameOverlayKind {
    pub(super) fn color(self) -> Color {
        let [r, g, b] = match self {
            Self::Damage => [242, 93, 98],
            Self::BatchBreak { .. } => [250, 193, 77],
            Self::IsolatedLayer => [185, 144, 251],
            Self::Container(_) => [74, 212, 237],
            Self::AlphaHit => [92, 216, 154],
            Self::NodeBytes(_) => [240, 133, 216],
            Self::Survivor(ReloadDecision::Preserve) => [148, 219, 110],
            Self::Survivor(_) => [245, 150, 88],
        };
        Color::from_srgb8(r, g, b, 230)
    }
}

/// Owned diagnostic mark copied out of a subject frame for the inspector.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameOverlay {
    pub(crate) bounds: Rect,
    pub(crate) node: u64,
    pub(crate) kind: FrameOverlayKind,
}

impl FrameOverlay {
    /// Logical mark bounds clipped to the inspected viewport.
    pub const fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Opaque diagnostic identity. Zero marks a surface-level event.
    pub const fn node(&self) -> u64 {
        self.node
    }

    /// Diagnostic payload that determines how the mark is rendered.
    pub const fn kind(&self) -> FrameOverlayKind {
        self.kind
    }
}

const MAX_TRANSFORM_DEPTH: usize = 64;

enum SubjectLabel {
    Source(smol_str::SmolStr),
    Fallback(smol_str::SmolStr),
}

/// Bounded-capacity, owned post-Phase-B values in the subject's logical surface coordinates.
/// The producer copies visible regions after layout/paint or after collecting renderer batches.
pub struct InspectorSnapshot {
    subject: Option<SubjectLabel>,
    frame: u64,
    viewport: Rect,
    truncated: bool,
    marks: Vec<FrameOverlay>,
}

impl fmt::Debug for InspectorSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InspectorSnapshot")
            .field("frame", &self.frame)
            .field("viewport", &self.viewport)
            .field("truncated", &self.truncated)
            .field("marks", &self.marks())
            .finish()
    }
}

impl InspectorSnapshot {
    /// Maximum number of visible marks stored in one snapshot.
    pub const CAPACITY: usize = 512;

    /// Starts an empty snapshot for a frame and its logical clipping rectangle.
    pub fn new(frame: u64, viewport: Rect) -> Self {
        Self {
            subject: None,
            frame,
            viewport,
            truncated: false,
            marks: Vec::new(),
        }
    }

    /// Copy the selected node's source into the isolated inspector frame.
    pub fn inspect_node(&mut self, tree: &fret_core::UiTree, node: fret_core::NodeId) {
        self.subject = match crate::elements::public_origin(tree, node) {
            Some(origin) => Some(SubjectLabel::Source(smol_str::format_smolstr!("{origin}"))),
            None => crate::elements::fallback_label(tree, node).map(SubjectLabel::Fallback),
        };
    }
    /// The selected node's authored location, if source metadata was supplied.
    pub fn source_origin(&self) -> Option<&str> {
        match self.subject.as_ref()? {
            SubjectLabel::Source(origin) => Some(origin),
            SubjectLabel::Fallback(_) => None,
        }
    }
    /// Label for the panel, including a redacted kind and key fallback.
    pub fn node_label(&self) -> Option<&str> {
        match self.subject.as_ref()? {
            SubjectLabel::Source(label) | SubjectLabel::Fallback(label) => Some(label),
        }
    }

    /// Returns the subject frame ordinal supplied by the producer.
    pub fn frame(&self) -> u64 {
        self.frame
    }
    /// Returns the logical bounds used to clip incoming marks.
    pub fn viewport(&self) -> Rect {
        self.viewport
    }
    /// Reports whether visible marks were dropped because the snapshot filled up.
    pub fn truncated(&self) -> bool {
        self.truncated
    }
    /// Borrows accepted marks in recording order.
    pub fn marks(&self) -> &[FrameOverlay] {
        &self.marks
    }

    fn record(&mut self, node: u64, bounds: Rect, kind: FrameOverlayKind) {
        let Some(bounds) = bounds
            .intersection(self.viewport)
            .filter(|&rect| crate::valid_rect(rect))
        else {
            return;
        };
        if self.marks.len() < Self::CAPACITY {
            self.marks.push(FrameOverlay { bounds, node, kind });
        } else {
            self.truncated = true;
        }
    }

    /// Copies visible portions of the frame's damage region into the snapshot.
    pub fn record_damage(&mut self, damage: DamageRegion) {
        for bounds in damage.clip_to_bounds(self.viewport).iter() {
            self.record(0, bounds, FrameOverlayKind::Damage);
        }
    }

    /// Captures visible batch boundaries with their reasons and first instance indices.
    pub fn record_batches(&mut self, batches: impl IntoIterator<Item = BatchTrace>) {
        for batch in batches {
            self.record(
                0,
                batch.rect,
                FrameOverlayKind::BatchBreak {
                    reason: batch.reason,
                    instance_start: batch.instance_start,
                },
            );
        }
    }

    /// Projects authored layer sizing hints through the settled command transforms.
    /// Use `record_layer_bounds` for final extents available from the renderer.
    pub fn record_isolation(&mut self, draw: &DrawList) {
        let mut saved = Vec::new();
        let mut overflow_depth = 0usize;
        let mut transform = Homography2d::IDENTITY;
        for command in draw.commands() {
            match *command {
                DrawCmd::PushTransform(id) => {
                    if saved.len() < MAX_TRANSFORM_DEPTH {
                        saved.push(transform);
                    } else {
                        overflow_depth = overflow_depth.saturating_add(1);
                    }
                    if let Some(matrix) = draw.transform(id) {
                        transform = transform.compose(Homography2d::from_mat4_z0(*matrix));
                    }
                }
                DrawCmd::PopTransform => {
                    if overflow_depth > 0 {
                        overflow_depth -= 1;
                    } else {
                        transform = saved.pop().unwrap_or(Homography2d::IDENTITY);
                    }
                }
                DrawCmd::PushLayer { bounds, .. } => {
                    if let Some(bounds) = transform.bounds(bounds) {
                        self.record_layer_bounds(bounds);
                    }
                }
                _ => {}
            }
        }
    }

    /// Records the viewport intersection of an isolated layer's rendered extent.
    pub fn record_layer_bounds(&mut self, bounds: Rect) {
        self.record(0, bounds, FrameOverlayKind::IsolatedLayer);
    }

    /// Associates container sizing evidence with a node's visible logical bounds.
    pub fn record_container(&mut self, node: u64, bounds: Rect, axes: ContainerAxisProof) {
        self.record(node, bounds, FrameOverlayKind::Container(axes));
    }

    /// Marks a node's visible area with its attributed memory cost in bytes.
    pub fn record_node_bytes(&mut self, node: u64, bounds: Rect, bytes: u32) {
        self.record(node, bounds, FrameOverlayKind::NodeBytes(bytes));
    }

    /// Records merged horizontal texel runs for a mask stretched across `bounds`.
    /// For atlas, clipped, or transformed sprites, pass projected runs with `record_alpha_bounds`.
    pub fn record_alpha_mask(&mut self, node: u64, bounds: Rect, mask: &AlphaHitMask) {
        if bounds.intersection(self.viewport).is_none() {
            return;
        }
        let [columns, rows] = mask.size();
        let [width, height] = [columns as f64, rows as f64];
        for row in 0..rows {
            let mut start = None;
            let v = ((f64::from(row) + 0.5) / height) as f32;
            for column in 0..=columns {
                let u = ((f64::from(column) + 0.5) / width) as f32;
                if column < columns && mask.hit_uv([u, v]) {
                    start.get_or_insert(column);
                } else if let Some(first) = start.take() {
                    let bounds = Rect::new(
                        bounds.x + (f64::from(first) / width) as f32 * bounds.width,
                        bounds.y + (f64::from(row) / height) as f32 * bounds.height,
                        (f64::from(column - first) / width) as f32 * bounds.width,
                        (1.0 / height) as f32 * bounds.height,
                    );
                    self.record_alpha_bounds(node, bounds);
                    if self.truncated {
                        return;
                    }
                }
            }
        }
    }

    /// Records an already projected alpha hit region in surface coordinates.
    pub fn record_alpha_bounds(&mut self, node: u64, bounds: Rect) {
        self.record(node, bounds, FrameOverlayKind::AlphaHit);
    }

    /// Copies current survivor IDs and geometry while the report is owned by the producer.
    pub fn record_survivors(
        &mut self,
        report: &PatchImpactReport,
        mut bounds: impl FnMut(NodeId) -> Option<Rect>,
    ) {
        for survivor in &report.survivors {
            if let Some(node) = survivor.current()
                && let Some(bounds) = bounds(node)
            {
                self.record(
                    node.semantics_id(),
                    bounds,
                    FrameOverlayKind::Survivor(survivor.decision()),
                );
            }
        }
    }
}
use std::fmt;
