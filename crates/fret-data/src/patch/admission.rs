use crate::expr::EvalFault;
use crate::sandbox::{
    Checked, GpuAdmissionLimits, GpuAdmissionResource as Resource, GpuSurfaceBounds,
    ValidationIssue, ValidationKind, issue,
};
use crate::{SourceSpan, UiValue};
use fret_render::{ClipShape, DrawCmd, DrawList};

/// Conservative simultaneous demand. Carry reservations forward for paint that can
/// overlap the next candidate, including exiting samples and host attachments.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[non_exhaustive]
pub struct GpuAdmissionBudget {
    /// Worst-case count of isolated render layers.
    pub isolated_layers: u64,
    /// Maximum depth of nested GPU effects.
    pub nesting_depth: u64,
    /// Worst-case count of backdrop blur passes admitted by the blueprint.
    pub backdrop_blurs: u64,
    /// Maximum admitted blur radius.
    pub blur_radius: u64,
    /// Worst-case count of clip-path allocations.
    pub clip_paths: u64,
    /// Estimated offscreen pixel samples for the admitted surface bounds.
    pub offscreen_samples: u64,
}

impl GpuAdmissionBudget {
    /// Applies caller overrides to this configuration.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Combines simultaneous demands. Independent depth maxima may be added to
    /// bound a retained branch drawn inside a new or host-owned compositing scope.
    pub fn combine(self, other: Self, span: SourceSpan) -> Checked<Self> {
        Ok(Self {
            isolated_layers: add(self.isolated_layers, other.isolated_layers, span)?,
            nesting_depth: add(self.nesting_depth, other.nesting_depth, span)?,
            backdrop_blurs: add(self.backdrop_blurs, other.backdrop_blurs, span)?,
            blur_radius: self.blur_radius.max(other.blur_radius),
            clip_paths: add(self.clip_paths, other.clip_paths, span)?,
            offscreen_samples: add(self.offscreen_samples, other.offscreen_samples, span)?,
        })
    }

    /// Checks each counted resource against the corresponding admission limit.
    pub fn check(self, limits: GpuAdmissionLimits, span: SourceSpan) -> Checked<()> {
        for (resource, requested, limit) in [
            (
                Resource::IsolatedLayers,
                self.isolated_layers,
                limits.max_isolated_layers.into(),
            ),
            (
                Resource::NestingDepth,
                self.nesting_depth,
                limits.max_nesting_depth.into(),
            ),
            (
                Resource::BackdropBlurs,
                self.backdrop_blurs,
                limits.max_backdrop_blurs.into(),
            ),
            (
                Resource::BlurRadius,
                self.blur_radius,
                limits.max_blur_radius.into(),
            ),
            (
                Resource::ClipPaths,
                self.clip_paths,
                limits.max_clip_paths.into(),
            ),
            (
                Resource::OffscreenSamples,
                self.offscreen_samples,
                u64::from(limits.max_offscreen_megapixels) * 1_000_000,
            ),
        ] {
            if requested > limit {
                return Err(issue(
                    ValidationKind::GpuLimit(resource),
                    span,
                    format!("GPU {resource:?} demand of {requested} exceeds the limit of {limit}"),
                ));
            }
        }
        Ok(())
    }

    /// Accounts for already extracted paint at a host-proved attachment extent.
    /// The caller also accounts for resource leases outside the draw list.
    pub fn from_retained_draw_list(list: &DrawList, bounds: GpuSurfaceBounds) -> Checked<Self> {
        let span = SourceSpan::default();
        let mut budget = Budget::new(Some(bounds));
        let mut layers = 0;
        let mut paths = 0;
        let mut clips = Vec::new();
        for command in list.commands() {
            match command {
                DrawCmd::PushLayer {
                    blend_mode, effect, ..
                } => {
                    layers = add(layers, 1, span)?;
                    budget.layer(layers, span)?;
                    if blend_mode.reads_destination() {
                        budget.reserve(1, span)?;
                    }
                    if let Some(effect) = effect
                        .and_then(|id| list.layer_effect(id))
                        .filter(|effect| effect.is_spatial())
                    {
                        let shadow = effect.drop_shadow.filter(|shadow| shadow.color.a > 0.0);
                        budget.reserve(u64::from(shadow.is_some()) + 1, span)?;
                        for radius in [effect.blur, shadow.map_or(0.0, |shadow| shadow.blur)] {
                            if radius > 0.0 {
                                budget.reserve_blurs(radius, 1, span)?;
                            }
                        }
                    }
                }
                DrawCmd::PopLayer => {
                    layers = layers
                        .checked_sub(1)
                        .ok_or_else(|| unproved(span, "balanced retained layer stack"))?
                }
                DrawCmd::PushClip(shape) => {
                    clips.push(paths);
                    let shaped = match shape {
                        ClipShape::Polygon(_) => true,
                        ClipShape::Box(shape) => shape.corners != Default::default(),
                    };
                    paths = add(paths, u64::from(shaped), span)?;
                    budget.demand.clip_paths = budget.demand.clip_paths.max(paths);
                }
                DrawCmd::PopClip => {
                    paths = clips
                        .pop()
                        .ok_or_else(|| unproved(span, "balanced retained clip stack"))?
                }
                DrawCmd::BackdropBlur { radius, .. } => budget.blur(*radius, span)?,
                _ => {}
            }
        }
        if layers != 0 || !clips.is_empty() {
            return Err(unproved(span, "balanced retained draw scopes"));
        }
        Ok(budget.demand)
    }
}
struct Budget {
    demand: GpuAdmissionBudget,
    bounds: Option<GpuSurfaceBounds>,
    scene_copy: bool,
}

impl Budget {
    fn new(bounds: Option<GpuSurfaceBounds>) -> Self {
        Self {
            demand: GpuAdmissionBudget::default(),
            bounds,
            scene_copy: false,
        }
    }

    fn layer(&mut self, depth: u64, span: SourceSpan) -> Checked<()> {
        self.count_layer(depth, span)?;
        self.reserve(3, span)
    }

    fn count_layer(&mut self, depth: u64, span: SourceSpan) -> Checked<()> {
        self.demand.isolated_layers = add(self.demand.isolated_layers, 1, span)?;
        self.demand.nesting_depth = self.demand.nesting_depth.max(depth);
        Ok(())
    }

    fn blur(&mut self, radius: f32, span: SourceSpan) -> Checked<()> {
        if !radius.is_finite() {
            return Err(unproved(span, "finite maximum backdrop blur radius"));
        }
        if radius <= 0.0 {
            return Ok(());
        }
        self.demand.backdrop_blurs = add(self.demand.backdrop_blurs, 1, span)?;
        self.reserve_blurs(radius, 1, span)
    }

    fn reserve_blurs(&mut self, radius: f32, count: u64, span: SourceSpan) -> Checked<()> {
        let bounds = self.surface(span)?;
        let physical = f64::from(radius) * f64::from(bounds.max_scale());
        if physical.ceil() >= u64::MAX as f64 {
            return Err(overflow(span));
        }
        self.demand.blur_radius = self.demand.blur_radius.max(physical.ceil() as u64);
        // One capture, at most six reduction levels, and two ping-pong targets.
        self.reserve(count.checked_mul(9).ok_or_else(|| overflow(span))?, span)
    }

    fn reserve(&mut self, attachments: u64, span: SourceSpan) -> Checked<()> {
        let bounds = self.surface(span)?;
        let [width, height] = bounds.attachment_extent().map(u64::from);
        let pixels = width * height;
        let copies = add(attachments, u64::from(!self.scene_copy), span)?;
        let samples = pixels
            .checked_mul(u64::from(bounds.max_samples_per_pixel().get()))
            .and_then(|samples| samples.checked_mul(copies))
            .ok_or_else(|| overflow(span))?;
        self.demand.offscreen_samples = add(self.demand.offscreen_samples, samples, span)?;
        self.scene_copy = true;
        Ok(())
    }

    fn surface(&self, span: SourceSpan) -> Checked<GpuSurfaceBounds> {
        self.bounds
            .filter(|bounds| {
                !bounds.attachment_extent().contains(&0)
                    && bounds.max_scale().is_finite()
                    && bounds.max_scale() > 0.0
            })
            .ok_or_else(|| {
                unproved(
                    span,
                    "physical attachment extent, sample count, and rendering scale",
                )
            })
    }
}

fn scalar(value: &UiValue) -> Option<f32> {
    use fret_core::layout::Length;
    match value.length()? {
        Length::Px(value) if value.is_finite() => Some(value),
        _ => None,
    }
}

fn add(a: u64, b: u64, span: SourceSpan) -> Checked<u64> {
    a.checked_add(b).ok_or_else(|| overflow(span))
}

fn overflow(span: SourceSpan) -> ValidationIssue {
    issue(
        ValidationKind::Arithmetic(EvalFault::IntegerOverflow),
        span,
        "GPU admission arithmetic overflow",
    )
}

fn unproved(span: SourceSpan, what: &str) -> ValidationIssue {
    issue(
        ValidationKind::GpuBoundsUnproved,
        span,
        format!("GPU admission requires {what}"),
    )
}

/// Only overrides that fit the current GPU reservation may be applied in place.
pub(super) fn override_fits(property: &str, value: &UiValue) -> bool {
    match property {
        "opacity" => scalar(value).is_none_or(|value| value >= 1.0),
        "isolate-layer" => value.as_bool() != Some(true),
        "blend-mode" => *value == UiValue::Null || value.as_str() == Some("src-over"),
        "layer" => !matches!(
            value.as_str(),
            Some("persistent" | "popover" | "hover-card" | "menu" | "modal" | "tooltip")
        ),
        "backdrop-blur" => {
            *value == UiValue::Null || scalar(value).is_some_and(|value| value <= 0.0)
        }
        "radius"
        | "radius-start"
        | "radius-end"
        | "radius-top-start"
        | "radius-top-end"
        | "radius-bottom-end"
        | "radius-bottom-start"
        | "radius-top-left"
        | "radius-top-right"
        | "radius-bottom-right"
        | "radius-bottom-left" => scalar(value).is_none_or(|value| value <= 0.0),
        "filter" | "clip-path" | "background" | "border-color" | "shadow" | "box-shadow"
        | "gradient" | "ring-color" | "outline-color" | "material" | "drag-preview" => {
            *value == UiValue::Null || value.as_str() == Some("none")
        }
        name if name.starts_with("shadow-") || name.starts_with("inset-shadow-") => {
            *value == UiValue::Null || value.as_str() == Some("none")
        }
        _ => true,
    }
}
