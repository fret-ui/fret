use bitflags::bitflags;
use thiserror::Error;

use super::{Placement, PlacementAdjustments, PlacementSize};
use crate::{
    behaviors::finite,
    layout::{AnchorPlacement, AnchorPlacementSpec, normalize_anchor_offset},
};

/// Ordered alternatives considered when the requested placement overflows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackStrategy {
    /// Stay on the original axis. Cross-axis flipping also tries mirrored alignments.
    OppositeOnly,
    /// Try all placements, preferring the opposite side before the remaining candidates.
    BestFit,
    /// Try the indicated prefix in order. The omitted entries are ignored.
    Explicit([AnchorPlacement; 4], u8),
}

/// How to place a layer when its anchor lies behind the camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BehindPolicy {
    /// Suppress the layer until its anchor projects in front of the camera.
    Hide,
    /// Attach to the viewport boundary in the direction of the anchor.
    Clamp,
    /// Keep the layer visible even when its anchor lies behind the camera.
    Show,
}

/// How to place a layer when its projected anchor leaves the viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffscreenPolicy {
    /// Keep the original reference, subject to the collision pipeline.
    Visible,
    /// Suppress the layer while the entire reference is outside the viewport.
    Hide,
    /// Pin the reference to the viewport rectangle along a ray from its center.
    ClampRect,
    /// Pin the reference to the ellipse inscribed in the viewport.
    ClampEllipse,
}

/// Explicit replacement for the inherited flip and shift stages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollisionPolicy {
    /// Keep the preferred attachment and position.
    None,
    /// Try the opposite alignment and side on overflow.
    Flip,
    /// Slide parallel to the attachment edge.
    Shift,
    /// Flip alignment and side, then slide parallel to the attachment edge.
    FlipShift,
    /// Clamp both axes inside the viewport bounds.
    Clamp,
}

/// Placement overrides for a floating reference. Unspecified fields inherit the layer policy.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct PlacementPolicy {
    /// Logical attachment. Omit it to inherit the layer's preferred side and alignment.
    pub placement: Option<AnchorPlacement>,
    /// Validated overrides and any additional placement stages.
    pub pipeline: PlacementPipeline,
}

impl PlacementPolicy {
    /// Applies caller overrides and returns the updated configuration.
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Overrides flip and shift together while preserving inherited sizing, offsets and margin.
    pub fn with_collision(mut self, collision: CollisionPolicy) -> Self {
        let flip = matches!(
            collision,
            CollisionPolicy::Flip | CollisionPolicy::FlipShift
        );
        let shift = matches!(
            collision,
            CollisionPolicy::Shift | CollisionPolicy::FlipShift | CollisionPolicy::Clamp
        );
        self.pipeline.stages.insert(Stage::COLLISION_OVERRIDE);
        self.pipeline.stages.remove(Stage::LIMIT_TO_ANCHOR);
        self.pipeline
            .stages
            .set(Stage::NORMAL_TO_EDGE, collision == CollisionPolicy::Clamp);
        self.pipeline
            .stages
            .set(Stage::FLIP | Stage::CROSS_FLIP, flip);
        self.pipeline
            .stages
            .set(Stage::SHIFT | Stage::ALONG_EDGE, shift);
        self.pipeline
            .axes
            .remove(AxisStages::FLIP | AxisStages::SHIFT | AxisStages::SHIFT_VIEWPORT);
        self.pipeline.fallback = Fallback::OppositeOnly;
        self.pipeline.shift_padding = 0.0;
        self
    }

    /// Also clamp perpendicular to the attachment edge, allowing overlap with the anchor.
    pub fn with_normal_to_edge(mut self, enabled: bool) -> Self {
        self.pipeline.stages.set(Stage::NORMAL_TO_EDGE, enabled);
        self
    }

    pub(super) fn resolve(
        self,
        base: Option<Placement>,
        size: PlacementSize,
        anchored: bool,
    ) -> PlacementPipeline {
        let mut pipeline = self.pipeline;
        pipeline.size |= size;
        pipeline.preferred = self.placement.or(pipeline.preferred);
        if self.placement.is_some() {
            pipeline.stages.remove(Stage::PHYSICAL_SIDE);
        }
        if let Some(base) =
            base.filter(|_| !pipeline.stages.contains(Stage::EXPLICIT_REFERENCE_CLIP))
        {
            let base = PlacementPipeline::from_placement(base, size, anchored);
            pipeline.stages.insert(base.stages - Stage::PHYSICAL_SIDE);
            pipeline.axes = base.axes;
            if pipeline.preferred.is_none() {
                pipeline.preferred = base.preferred;
                pipeline.stages.set(
                    Stage::PHYSICAL_SIDE,
                    base.stages.contains(Stage::PHYSICAL_SIDE),
                );
            }
            if !pipeline.stages.contains(Stage::OFFSET) {
                pipeline.offset = base.offset;
            }
            if !pipeline.stages.contains(Stage::MARGIN) {
                pipeline.margin = base.margin;
            }
        }
        if pipeline
            .stages
            .intersects(Stage::COLLISION_OVERRIDE | Stage::FLIP)
        {
            pipeline.axes.remove(AxisStages::FLIP);
        }
        if pipeline
            .stages
            .intersects(Stage::COLLISION_OVERRIDE | Stage::SHIFT)
        {
            pipeline
                .axes
                .remove(AxisStages::SHIFT | AxisStages::SHIFT_VIEWPORT);
        }
        pipeline
    }
}

/// Compiles into one stage of the floating placement pipeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlacementStep {
    /// Moves the popup outward from the reference and along the attachment edge.
    Offset {
        /// Signed distance outward from the resolved side.
        main: f32,
        /// Distance toward cross-axis end, mirrored on block sides in RTL.
        cross: f32,
    },
    /// Chooses a fallback when it has strictly less overflow than the current choice.
    Flip {
        /// Include overflow parallel to the attachment edge in the score.
        cross_axis: bool,
        /// Placements to consider in addition to the requested placement.
        fallback: FallbackStrategy,
    },
    /// Slides the measured box within the collision boundary.
    Shift {
        /// Additional inset for shifting, independent of the viewport margin.
        padding: f32,
        /// Permit translation parallel to the attachment edge.
        along_edge: bool,
        /// Permit translation perpendicular to the attachment edge.
        normal_to_edge: bool,
        /// Limit the slide so it cannot move the popup past the reference.
        limit_to_anchor: bool,
    },
    /// Sets local reflow constraints from reference width and collision space.
    Size(PlacementSize),
    /// Positions an arrow on the final local border box.
    Arrow {
        /// Minimum corner clearance from the arrow box, capped to preserve centering.
        padding: f32,
    },
    /// Reports reference clipping and popup escape without suppressing placement.
    Hide,
}

/// Invalid configuration for a floating placement pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum PlacementConfigError {
    /// An offset, padding, or margin was not finite.
    #[error("placement values must be finite")]
    NonFinite,
    /// Arrow and shift padding must be nonnegative.
    #[error("placement padding must be nonnegative")]
    NegativePadding,
    /// The viewport margin must be nonnegative.
    #[error("placement margin must be nonnegative")]
    NegativeMargin,
    /// An explicit fallback must have one to four entries.
    #[error("explicit placement fallback length must be between one and four")]
    InvalidFallbackLength,
    /// A logical fallback was listed more than once.
    #[error("explicit placement fallbacks must be unique")]
    DuplicateFallback,
    /// A stage was specified more than once.
    #[error("each placement step kind may be specified only once")]
    DuplicateStep,
}

bitflags! {
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub(super) struct Stage: u16 {
        const OFFSET = 1 << 0;
        const FLIP = 1 << 1;
        const SIZE = 1 << 2;
        const SHIFT = 1 << 3;
        const ARROW = 1 << 4;
        const HIDE = 1 << 5;
        const CROSS_FLIP = 1 << 6;
        const ALONG_EDGE = 1 << 7;
        const NORMAL_TO_EDGE = 1 << 8;
        const LIMIT_TO_ANCHOR = 1 << 9;
        const EXPLICIT_REFERENCE_CLIP = 1 << 10;
        const UNCLIPPED_ATTACHMENT = 1 << 11;
        const PHYSICAL_SIDE = 1 << 12;
        const MARGIN = 1 << 13;
        const COLLISION_OVERRIDE = 1 << 14;
        const REFERENCE_ORIGIN = 1 << 15;
    }

    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub(super) struct AxisStages: u8 {
        const FLIP_X = 1 << 0;
        const FLIP_Y = 1 << 1;
        const SHIFT_X = 1 << 2;
        const SHIFT_Y = 1 << 3;
        const FIT_X = 1 << 4;
        const FIT_Y = 1 << 5;
        const SHIFT_VIEWPORT = 1 << 6;
        const FLIP = Self::FLIP_X.bits() | Self::FLIP_Y.bits();
        const SHIFT = Self::SHIFT_X.bits() | Self::SHIFT_Y.bits();
        const FIT = Self::FIT_X.bits() | Self::FIT_Y.bits();
    }

    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub(super) struct Projection: u8 {
        const HIDE_BEHIND = 1 << 0;
        const CLAMP_BEHIND = 1 << 1;
        const HIDE_OFFSCREEN = 1 << 2;
        const CLAMP_RECT = 1 << 3;
        const CLAMP_ELLIPSE = 1 << 4;
        const SHOW_BEHIND = 1 << 5;
    }
}

impl AxisStages {
    pub(super) fn from_adjustments(adjustments: PlacementAdjustments) -> Self {
        let mut axes = Self::SHIFT_VIEWPORT;
        for (stage, adjustment) in [
            (Self::FLIP_X, PlacementAdjustments::FLIP_X),
            (Self::FLIP_Y, PlacementAdjustments::FLIP_Y),
            (Self::SHIFT_X, PlacementAdjustments::SLIDE_X),
            (Self::SHIFT_Y, PlacementAdjustments::SLIDE_Y),
            (Self::FIT_X, PlacementAdjustments::RESIZE_X),
            (Self::FIT_Y, PlacementAdjustments::RESIZE_Y),
        ] {
            axes.set(stage, adjustments.contains(adjustment));
        }
        axes
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Fallback {
    #[default]
    OppositeOnly,
    BestFit,
    Explicit(u8),
}

/// Allocation-free placement stages in Offset → Flip → Size → Shift → Arrow/Hide order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacementPipeline {
    pub(super) offset: [f32; 2],
    pub(super) reference_offset: [f32; 2],
    pub(super) margin: f32,
    pub(super) shift_padding: f32,
    pub(super) arrow_padding: f32,
    pub(super) stages: Stage,
    pub(super) size: PlacementSize,
    pub(super) axes: AxisStages,
    pub(super) preferred: Option<AnchorPlacement>,
    pub(super) fallback: Fallback,
    pub(super) projection: Projection,
    fallbacks: [AnchorPlacement; 4],
}

impl Default for PlacementPipeline {
    fn default() -> Self {
        Self {
            offset: [0.0; 2],
            reference_offset: [0.0; 2],
            margin: 0.0,
            shift_padding: 0.0,
            arrow_padding: 0.0,
            stages: Stage::empty(),
            size: PlacementSize::empty(),
            axes: AxisStages::empty(),
            preferred: None,
            fallback: Fallback::default(),
            projection: Projection::empty(),
            fallbacks: [AnchorPlacement::BottomStart; 4],
        }
    }
}

impl PlacementPipeline {
    /// Resolves a live node reference against the current camera and surface before collision.
    pub fn with_anchor_projection(
        mut self,
        behind: BehindPolicy,
        offscreen: OffscreenPolicy,
    ) -> Self {
        self.projection = match behind {
            BehindPolicy::Hide => Projection::HIDE_BEHIND,
            BehindPolicy::Clamp => Projection::CLAMP_BEHIND,
            BehindPolicy::Show => Projection::SHOW_BEHIND,
        } | match offscreen {
            OffscreenPolicy::Visible => Projection::empty(),
            OffscreenPolicy::Hide => Projection::HIDE_OFFSCREEN,
            OffscreenPolicy::ClampRect => Projection::CLAMP_RECT,
            OffscreenPolicy::ClampEllipse => Projection::CLAMP_ELLIPSE,
        };
        self
    }

    pub(super) fn single_pass(mut self) -> Self {
        // Side-dependent caps require a measured box. Matching a known width is independent of side.
        self.size &= PlacementSize::MATCH_ANCHOR_WIDTH;
        self
    }

    /// Validates steps and compiles them into fixed fields. Input order is immaterial.
    pub fn try_from_steps(steps: &[PlacementStep]) -> Result<Self, PlacementConfigError> {
        use PlacementConfigError as Error;
        let mut pipeline = Self::default();
        for step in steps {
            let stage = match *step {
                PlacementStep::Offset { main, cross } => {
                    if !main.is_finite() || !cross.is_finite() {
                        return Err(Error::NonFinite);
                    }
                    pipeline.offset = [main, cross];
                    Stage::OFFSET
                }
                PlacementStep::Flip {
                    cross_axis,
                    fallback,
                } => {
                    pipeline.fallback = match fallback {
                        FallbackStrategy::OppositeOnly => Fallback::OppositeOnly,
                        FallbackStrategy::BestFit => Fallback::BestFit,
                        FallbackStrategy::Explicit(placements, len) => {
                            let active = placements
                                .get(..usize::from(len))
                                .filter(|active| !active.is_empty())
                                .ok_or(Error::InvalidFallbackLength)?;
                            for (index, placement) in active.iter().enumerate() {
                                if active[..index].contains(placement) {
                                    return Err(Error::DuplicateFallback);
                                }
                            }
                            pipeline.fallbacks[..active.len()].copy_from_slice(active);
                            Fallback::Explicit(len)
                        }
                    };
                    pipeline.stages.set(Stage::CROSS_FLIP, cross_axis);
                    Stage::FLIP
                }
                PlacementStep::Size(size) => {
                    pipeline.size = size;
                    Stage::SIZE
                }
                PlacementStep::Shift {
                    padding,
                    along_edge,
                    normal_to_edge,
                    limit_to_anchor,
                } => {
                    pipeline.shift_padding = checked_padding(padding)?;
                    pipeline.stages.set(Stage::ALONG_EDGE, along_edge);
                    pipeline.stages.set(Stage::NORMAL_TO_EDGE, normal_to_edge);
                    pipeline.stages.set(Stage::LIMIT_TO_ANCHOR, limit_to_anchor);
                    Stage::SHIFT
                }
                PlacementStep::Arrow { padding } => {
                    pipeline.arrow_padding = checked_padding(padding)?;
                    Stage::ARROW
                }
                PlacementStep::Hide => Stage::HIDE,
            };
            if pipeline.stages.contains(stage) {
                return Err(Error::DuplicateStep);
            }
            pipeline.stages.insert(stage);
        }
        Ok(pipeline)
    }

    /// Insets the collision boundary for all stages by a validated viewport margin.
    pub fn try_with_margin(mut self, margin: f32) -> Result<Self, PlacementConfigError> {
        if !margin.is_finite() {
            return Err(PlacementConfigError::NonFinite);
        }
        if margin < 0.0 {
            return Err(PlacementConfigError::NegativeMargin);
        }
        self.margin = margin;
        self.stages.insert(Stage::MARGIN);
        Ok(self)
    }

    /// Translates the reference rectangle by a finite, signed logical `[inline, block]` offset.
    pub fn try_with_reference_offset(
        mut self,
        offset: [f32; 2],
    ) -> Result<Self, PlacementConfigError> {
        if !offset.into_iter().all(f32::is_finite) {
            return Err(PlacementConfigError::NonFinite);
        }
        self.reference_offset = offset;
        Ok(self)
    }

    /// Builds a pipeline from physical placement and its independent axis adjustments.
    pub fn from_placement(placement: Placement, size: PlacementSize, anchored: bool) -> Self {
        let mut stages = Stage::EXPLICIT_REFERENCE_CLIP;
        stages.set(Stage::REFERENCE_ORIGIN, !anchored);
        stages.set(Stage::PHYSICAL_SIDE, placement.side.axis() == 0);
        stages.set(Stage::ARROW, anchored);
        Self {
            stages,
            size,
            axes: AxisStages::from_adjustments(placement.adjustments),
            preferred: Some(AnchorPlacement::from_side_align(
                placement.side,
                placement.align,
                false,
            )),
            offset: [finite(placement.gap), 0.0],
            margin: finite(placement.margin).max(0.0),
            ..Self::default()
        }
    }

    /// Adapts a declarative attachment's logical offset, main-axis flip, and two-axis shift.
    /// The visible slice informs flip, but final coordinates still attach to the full reference.
    pub fn from_anchor_spec(spec: AnchorPlacementSpec) -> Self {
        let mut stages =
            Stage::ARROW | Stage::HIDE | Stage::UNCLIPPED_ATTACHMENT | Stage::COLLISION_OVERRIDE;
        stages.set(Stage::FLIP, spec.flip);
        stages.set(
            Stage::SHIFT | Stage::ALONG_EDGE | Stage::NORMAL_TO_EDGE,
            spec.clamp_to_viewport,
        );
        Self {
            stages,
            preferred: Some(spec.placement),
            reference_offset: spec.offset.map(normalize_anchor_offset),
            ..Self::default()
        }
    }

    pub(super) fn explicit_fallbacks(&self, len: u8) -> impl Iterator<Item = AnchorPlacement> + '_ {
        self.fallbacks.iter().copied().take(usize::from(len))
    }
}

fn checked_padding(value: f32) -> Result<f32, PlacementConfigError> {
    if !value.is_finite() {
        Err(PlacementConfigError::NonFinite)
    } else if value < 0.0 {
        Err(PlacementConfigError::NegativePadding)
    } else {
        Ok(value)
    }
}
