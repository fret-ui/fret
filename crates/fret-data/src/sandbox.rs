//! Admission policies and resource quotas for declarative UI.

use crate::ParseLimits;
#[cfg(feature = "source")]
use crate::patch::{MountOptions, mount_internal};
use crate::{
    BlueprintError, DataStore, MountId, PathOrigin, PathPrivacy, SourceSpan as Span, UiBlueprint,
    UiValue,
    asset::{AssetUri, PackageRoots, binding_uri, valid_scheme},
    blueprint::{invalid, namespace_segment},
    macros::{accessors, data_records},
    patch::{CompiledModule, CustomTagSpec},
    runtime::MountedBundle,
    schema::builtin_tag,
    value::is_system_token,
};
use fret_core::UiTree;
use rustc_hash::{FxHashMap, FxHashSet};
use smol_str::SmolStr;
use std::{fmt, num::NonZeroU32, ops::BitOr, sync::Arc};

data_records! {
    /// Resource charged against a mount's [`SandboxLimits`].
    [Clone, Copy, PartialEq, Eq] pub enum SandboxLimit {
        /// Authored or expanded nodes counted during admission.
        Nodes,
        /// Nesting depth of the mounted node hierarchy.
        Depth,
        /// Items in a list or loop expansion.
        ForItems,
        /// Reactive bindings retained by the mount.
        Bindings,
        /// Computed declarations in the blueprint.
        Computed,
        /// Operations within a single expression.
        ExprOps,
        /// UTF-8 bytes in one string.
        StringBytes,
        /// Operations in a single patch batch.
        PatchOpsPerBatch,
        /// Operations in one event handler.
        EventOps,
        /// Style rules across sheets and themes.
        StyleRules,
        /// Candidates in one cascade index bucket.
        RulesPerBucket,
        /// Visual projections subscribed to one source node.
        VisualSubscribers,
        /// Authored stops across animation timelines.
        Keyframes,
        /// Nodes contributing private style facts.
        AttributeOwners,
        /// Concurrent overlays including retained exits.
        Overlays,
        /// Concurrent interaction timers.
        Timers,
    }
    /// Bounds source nodes and entries, expanded visits, expression work, and individual strings.
    #[non_exhaustive]
    [Clone, Copy, PartialEq, Eq] pub struct SandboxLimits {
        /// Maximum node count during admission and expansion.
        pub max_nodes: usize,
        /// Maximum node depth, counting a mounted root as depth one.
        pub max_depth: usize,
        /// Maximum entries per list or loop expansion.
        pub max_for_items: usize,
        /// Maximum reactive bindings per mount.
        pub max_bindings: usize,
        /// Maximum computed declarations per mount.
        pub max_computed: usize,
        /// Maximum operation count per expression.
        pub max_expr_ops: usize,
        /// Maximum UTF-8 byte length of an individual string or object key.
        pub max_string_bytes: usize,
        /// Maximum patch operations accepted together.
        pub max_patch_ops_per_batch: usize,
        /// Maximum operations in an individual event handler.
        pub max_event_ops: usize,
        /// Total authored style rules across the base sheet, themes, and cascade layers.
        pub max_style_rules: usize,
        /// Distinct rule candidates per cascade index bucket.
        pub max_rules_per_bucket: usize,
        /// Outgoing visual projection edges per source node.
        pub max_visual_subscribers: usize,
        /// Total authored `at` stops across all keyframe timelines.
        pub max_keyframes: usize,
        /// Maximum number of nodes with private style fact contributions.
        pub max_attribute_owners: usize,
        /// Simultaneous overlay presentations, including retained visual exits.
        pub max_overlays: usize,
        /// Simultaneous scheduled interaction timers.
        pub max_timers: usize,
        /// Per-mount GPU compositing ceilings for restricted content.
        pub gpu: GpuAdmissionLimits,
    }
    /// Upper bounds on compositing work admitted for one restricted mount.
    #[non_exhaustive]
    [Clone, Copy, PartialEq, Eq] pub struct GpuAdmissionLimits {
        /// Maximum number of layers requiring isolated rendering.
        pub max_isolated_layers: u32,
        /// Maximum depth of nested compositing layers.
        pub max_nesting_depth: u32,
        /// Maximum number of backdrop blur operations.
        pub max_backdrop_blurs: u32,
        /// Maximum effective radius in physical pixels, before downsampling.
        pub max_blur_radius: u32,
        /// Maximum number of path clips charged to this mount.
        pub max_clip_paths: u32,
        /// Maximum aggregate offscreen samples in units of 1,000,000 samples.
        pub max_offscreen_megapixels: u32,
    }
    /// Host-proved upper bound for the candidate surface's compositing attachments.
    [Clone, Copy, PartialEq] pub struct GpuSurfaceBounds {
        attachment_extent: [u32; 2],
        max_scale: f32,
        max_samples_per_pixel: NonZeroU32,
    }
    /// Compositing cost that exceeded the host's admission budget.
    [Clone, Copy, PartialEq, Eq] pub enum GpuAdmissionResource {
        /// Layers requiring their own render targets.
        IsolatedLayers,
        /// Peak compositing layer depth.
        NestingDepth,
        /// Backdrop blur operations.
        BackdropBlurs,
        /// Effective blur radius in physical pixels before downsampling.
        BlurRadius,
        /// Path clips required by the candidate.
        ClipPaths,
        /// Aggregate sample count across offscreen attachments.
        OffscreenSamples,
    }
    /// Machine-readable reason for rejecting a blueprint or mount operation.
    #[non_exhaustive]
    [Clone, PartialEq, Eq] pub enum ValidationKind {
        /// The candidate exceeds a resource quota.
        Limit(SandboxLimit),
        /// The mount lacks a permitted namespace.
        Namespace,
        /// The primitive or material requires an unavailable capability.
        Tag,
        /// The requested read falls outside the mount's grants.
        ReadPath,
        /// The requested write falls outside the mount's grants.
        WritePath,
        /// The action is outside the permitted namespace or grants.
        Action,
        /// The asset URI or scheme is unavailable to this mount.
        Asset,
        /// The draft no longer matches the mounted source revision.
        StaleDraft,
        /// The operation requires a live mount.
        Unmounted,
        /// A referenced tree node is no longer available.
        MissingNode,
        /// The blueprint violates a structural or semantic requirement.
        Blueprint,
        /// An input binding names a seat role the host cannot resolve.
        UnknownInputSeatRole,
        /// Expression evaluation reported an arithmetic fault.
        Arithmetic(crate::expr::EvalFault),
        /// The estimated compositing cost exceeds a GPU ceiling.
        GpuLimit(GpuAdmissionResource),
        /// The host has not established sufficient bounds for offscreen work.
        GpuBoundsUnproved,
        /// The control could not attach to its declared parts.
        ControlAttachment(Box<crate::schema::ControlAttachError>),
    }
    /// A validation failure tied to a location in the candidate source.
    [Clone, PartialEq, Eq] pub struct ValidationIssue {
        kind: ValidationKind,
        span: Span,
        message: String,
    }
    /// An action the host can dispatch after obtaining any required confirmation.
    #[non_exhaustive]
    [Clone, Default] pub struct ActionPermission {
        /// Prompt the host must present for confirmation before dispatch, if required.
        pub confirmation: Option<SmolStr>,
    }
    /// Capabilities apply to a single mount.
    [Clone, Default, PartialEq] pub struct SandboxPolicy {
        /// Resource ceilings applied during admission and execution.
        pub limits: SandboxLimits,
        /// Primitive categories available to the mounted content.
        pub allowed_tags: SandboxTags,
        parse_limits: ParseLimits, allowed_namespaces: FxHashSet<MountId>,
        /// Required when the candidate needs offscreen attachments. The host must
        /// re-admit before presenting outside these bounds.
        pub gpu_surface: Option<GpuSurfaceBounds>,
        readable_host_paths: Grants, writable_host_paths: Grants,
        allowed_actions: Grants, action_prompts: Grants<SmolStr>,
        /// Canonical local and package-qualified assets granted to this mount.
        allowed_assets: Grants, allowed_schemes: FxHashSet<SmolStr>, trusted: bool,
    }
    /// Explicit trust profile for mounting, loading, or reloading a blueprint in a `UiTree`.
    ///
    /// First-party signed `.fretb` or host-owned mounts use [`MountProfile::Trusted`] to avoid
    /// per-frame ACL, fuel, or GPU-admission prepass overhead while keeping `< 1ns` generational
    /// checks unconditionally active. Untrusted Mods use [`MountProfile::Sandboxed`], enforcing
    /// their [`SandboxPolicy`] inside the same `UiTree`.
    #[non_exhaustive]
    [Clone, Default, PartialEq] pub enum MountProfile {
        /// First-party trusted mount with zero per-frame sandbox overhead.
        #[default]
        Trusted,
        /// Untrusted or restricted mount enforced by the supplied [`SandboxPolicy`].
        Sandboxed(Box<SandboxPolicy>),
    }
    /// A pinned source snapshot for restricted mounts and policy changes.
    [Clone] pub struct BlueprintDraft { source: Arc<UiBlueprint>, }
    [Clone, PartialEq] pub(crate) struct Sandbox { pub policy: Arc<SandboxPolicy>, pub namespace: MountId, }
}

impl ValidationIssue {
    /// Associates a validation failure with its source span.
    pub fn new(kind: ValidationKind, span: Span, message: String) -> Self {
        Self {
            kind,
            span,
            message,
        }
    }

    /// Category callers can match without parsing the diagnostic.
    pub fn kind(&self) -> &ValidationKind {
        &self.kind
    }

    /// Source byte range associated with the failure.
    pub fn span(&self) -> Span {
        self.span
    }

    /// Human-readable detail for the author or host.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl GpuSurfaceBounds {
    /// Rejects zero attachment dimensions and nonpositive or nonfinite scale bounds.
    pub fn new(
        attachment_extent: [u32; 2],
        max_scale: f32,
        max_samples_per_pixel: NonZeroU32,
    ) -> Option<Self> {
        if attachment_extent.contains(&0) || !max_scale.is_finite() || max_scale <= 0.0 {
            return None;
        }
        Some(Self {
            attachment_extent,
            max_scale,
            max_samples_per_pixel,
        })
    }

    /// Maximum allocated width and height, including renderer bucket rounding,
    /// retained textures, and the full-size scene copy.
    pub fn attachment_extent(&self) -> [u32; 2] {
        self.attachment_extent
    }

    /// Upper bound on the renderer's physical pixels per logical pixel.
    pub fn max_scale(&self) -> f32 {
        self.max_scale
    }

    /// Upper bound on samples per pixel, including temporary attachments.
    pub fn max_samples_per_pixel(&self) -> NonZeroU32 {
        self.max_samples_per_pixel
    }
}

impl ActionPermission {
    /// Applies caller overrides and returns the updated configuration.
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
}
pub(crate) type Checked<T> = Result<T, ValidationIssue>;

impl fmt::Display for ValidationIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} at byte {}: {}",
            self.kind, self.span.start, self.message
        )
    }
}
impl std::error::Error for ValidationIssue {}

accessors! {
    pub(crate) fn issue(kind: ValidationKind, span: Span, message: impl Into<String>) -> ValidationIssue =
        ValidationIssue { kind, span, message: message.into() };
}
impl SandboxLimit {
    accessors! {
        pub(crate) fn issue(self, max: usize, span: Span) -> ValidationIssue =
            issue(ValidationKind::Limit(self), span, format!("{self:?} limit of {max} exceeded"));
    }
}
impl From<BlueprintError> for ValidationIssue {
    fn from(error: BlueprintError) -> Self {
        issue(error.kind, error.span, error.message)
    }
}
impl From<ValidationIssue> for BlueprintError {
    fn from(issue: ValidationIssue) -> Self {
        match issue.kind {
            ValidationKind::ControlAttachment(error) => (*error).into(),
            kind => BlueprintError {
                kind,
                ..invalid(issue.span, issue.message)
            },
        }
    }
}
impl Default for SandboxLimits {
    accessors! {
        fn default() -> Self = Self {
            max_nodes: 4096, max_depth: 64, max_for_items: 512, max_bindings: 4096,
            max_computed: 128, max_expr_ops: 128, max_string_bytes: 16 * 1024, max_patch_ops_per_batch: 128, max_event_ops: 32,
            max_style_rules: 256, max_rules_per_bucket: 256, max_visual_subscribers: 64,
            max_keyframes: 256, max_attribute_owners: 4096,
            max_overlays: 16, max_timers: 32, gpu: GpuAdmissionLimits::default(),
        };
    }
}
impl SandboxLimits {
    accessors! {
        pub(crate) fn check(self, kind: SandboxLimit, count: usize, span: Span) -> Checked<()> = {
            let limit = match kind {
                SandboxLimit::Nodes => self.max_nodes, SandboxLimit::Depth => self.max_depth,
                SandboxLimit::ForItems => self.max_for_items, SandboxLimit::Bindings => self.max_bindings,
                SandboxLimit::Computed => self.max_computed, SandboxLimit::ExprOps => self.max_expr_ops,
                SandboxLimit::StringBytes => self.max_string_bytes, SandboxLimit::PatchOpsPerBatch => self.max_patch_ops_per_batch,
                SandboxLimit::EventOps => self.max_event_ops,
                SandboxLimit::StyleRules => self.max_style_rules, SandboxLimit::Keyframes => self.max_keyframes,
                SandboxLimit::RulesPerBucket => self.max_rules_per_bucket,
                SandboxLimit::VisualSubscribers => self.max_visual_subscribers,
                SandboxLimit::AttributeOwners => self.max_attribute_owners,
                SandboxLimit::Overlays => self.max_overlays, SandboxLimit::Timers => self.max_timers,
            };
            (count <= limit).then_some(()).ok_or_else(|| kind.issue(limit, span))
        };
    }
}

impl Default for GpuAdmissionLimits {
    fn default() -> Self {
        Self {
            max_isolated_layers: 128,
            max_nesting_depth: 32,
            max_backdrop_blurs: 64,
            max_blur_radius: 512,
            max_clip_paths: 64,
            max_offscreen_megapixels: 64,
        }
    }
}

impl GpuAdmissionLimits {
    /// Applies caller overrides and returns the updated configuration.
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    fn intersect(self, other: Self) -> Self {
        Self {
            max_isolated_layers: self.max_isolated_layers.min(other.max_isolated_layers),
            max_nesting_depth: self.max_nesting_depth.min(other.max_nesting_depth),
            max_backdrop_blurs: self.max_backdrop_blurs.min(other.max_backdrop_blurs),
            max_blur_radius: self.max_blur_radius.min(other.max_blur_radius),
            max_clip_paths: self.max_clip_paths.min(other.max_clip_paths),
            max_offscreen_megapixels: self
                .max_offscreen_megapixels
                .min(other.max_offscreen_megapixels),
        }
    }
}

/// Sealed primitive categories. Unknown tags have no capability bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxTags(u8);
impl SandboxTags {
    /// Empty capability set. A tag requiring this value cannot be granted.
    pub const NONE: Self = Self(0);
    /// Permits layout containers and scroll views.
    pub const BOX: Self = Self(1);
    /// Permits text display and text editing primitives.
    pub const TEXT: Self = Self(2);
    /// Permits image and sprite primitives subject to asset grants.
    pub const SPRITE: Self = Self(4);
    /// Permits embedded viewport primitives.
    pub const VIEWPORT: Self = Self(8);
    /// Permits custom primitives and material use.
    pub const CUSTOM: Self = Self(16);

    accessors! {
        fn contains(self, tag: Self) -> bool = tag != Self::NONE && self.0 & tag.0 == tag.0;
    }

    pub(crate) fn require_material(self, span: Span) -> Checked<()> {
        self.contains(Self::CUSTOM).then_some(()).ok_or_else(|| {
            issue(
                ValidationKind::Tag,
                span,
                "material capability is not allowed",
            )
        })
    }
}
impl Default for SandboxTags {
    accessors! { fn default() -> Self = Self::BOX | Self::TEXT | Self::SPRITE; }
}
impl BitOr for SandboxTags {
    type Output = Self;
    accessors! { fn bitor(self, rhs: Self) -> Self = Self(self.0 | rhs.0); }
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Grants<T = ()> {
    exact: FxHashMap<SmolStr, T>,
    prefixes: FxHashMap<SmolStr, T>,
}

impl<T> Grants<T> {
    fn matching_prefix(&self, name: &str, separator: char) -> Option<&T> {
        std::iter::once(name)
            .chain(name.rmatch_indices(separator).map(|(end, _)| &name[..end]))
            .find_map(|prefix| self.prefixes.get(prefix))
    }

    fn matching(&self, name: &str, separator: char) -> Option<&T> {
        self.exact
            .get(name)
            .or_else(|| self.matching_prefix(name, separator))
    }
}

impl Grants {
    fn intersect(&self, other: &Self, separator: char) -> Self {
        Self {
            exact: [(self, other), (other, self)]
                .into_iter()
                .flat_map(|(grants, filter)| {
                    grants
                        .exact
                        .keys()
                        .filter(move |name| filter.matching(name, separator).is_some())
                })
                .map(|name| (name.clone(), ()))
                .collect(),
            prefixes: [(self, other), (other, self)]
                .into_iter()
                .flat_map(|(grants, filter)| {
                    grants
                        .prefixes
                        .keys()
                        .filter(move |prefix| filter.matching_prefix(prefix, separator).is_some())
                })
                .map(|prefix| (prefix.clone(), ()))
                .collect(),
        }
    }
}

fn dotted_prefix(prefix: SmolStr) -> Option<SmolStr> {
    let path = prefix.strip_suffix('.').unwrap_or(&prefix);
    if !path.split('.').all(namespace_segment) {
        return None;
    }
    Some(if path.len() == prefix.len() {
        prefix
    } else {
        path.into()
    })
}

fn update_prompt(
    prompts: &mut FxHashMap<SmolStr, SmolStr>,
    name: SmolStr,
    permission: ActionPermission,
) {
    if let Some(prompt) = permission.confirmation {
        prompts.insert(name, prompt);
    } else {
        prompts.remove(&name);
    }
}

impl SandboxPolicy {
    pub(crate) fn is_trusted(&self) -> bool {
        self.trusted
    }

    /// Bounds source parsing and computed replacement fragments.
    pub fn with_parse_limits(mut self, limits: ParseLimits) -> Self {
        self.parse_limits = limits;
        self
    }

    #[cfg(feature = "source")]
    pub(crate) fn parse_limits(&self) -> ParseLimits {
        self.parse_limits.with(|options| {
            options.max_depth = self.parse_limits.max_depth.min(self.limits.max_depth)
        })
    }

    accessors! {
        /// Grants the given namespace. Host paths, actions, and assets require their own grants.
        pub fn for_mount(namespace: MountId) -> Self = Self {
            allowed_namespaces: FxHashSet::from_iter([namespace]), ..Self::default()
        };
        /// Gives host-owned editors the ordinary authoring privileges of a trusted mount.
        /// Existing sandboxed mounts continue to use their original policy.
        pub fn trusted() -> Self = Self { trusted: true, ..Self::default() };
    }

    /// Adds a mount namespace without granting access to host data.
    pub fn allow_namespace(&mut self, namespace: MountId) -> &mut Self {
        self.allowed_namespaces.insert(namespace);
        self
    }

    /// Grants read access to one exact host path.
    pub fn allow_read(&mut self, path: impl Into<SmolStr>) -> &mut Self {
        self.readable_host_paths.exact.insert(path.into(), ());
        self
    }

    /// Grants write access to one exact host path independently of read access.
    pub fn allow_write(&mut self, path: impl Into<SmolStr>) -> &mut Self {
        self.writable_host_paths.exact.insert(path.into(), ());
        self
    }

    /// Grants reads on the supplied host path and its dot-separated descendants.
    pub fn allow_read_prefix(&mut self, prefix: impl Into<SmolStr>) -> &mut Self {
        if let Some(prefix) = dotted_prefix(prefix.into()) {
            self.readable_host_paths.prefixes.insert(prefix, ());
        }
        self
    }

    /// Grants writes on the supplied host path and its descendants. Reads still need a grant.
    pub fn allow_write_prefix(&mut self, prefix: impl Into<SmolStr>) -> &mut Self {
        if let Some(prefix) = dotted_prefix(prefix.into()) {
            self.writable_host_paths.prefixes.insert(prefix, ());
        }
        self
    }

    /// Grants one exact action name and updates its confirmation prompt.
    pub fn allow_action(
        &mut self,
        name: impl Into<SmolStr>,
        permission: ActionPermission,
    ) -> &mut Self {
        let name = name.into();
        self.allowed_actions.exact.insert(name.clone(), ());
        update_prompt(&mut self.action_prompts.exact, name, permission);
        self
    }

    /// Grants an action name and its dot-separated descendants within the mount namespace.
    /// Confirmation can come from any matching grant, with exact prompts taking precedence.
    pub fn allow_action_prefix(
        &mut self,
        prefix: impl Into<SmolStr>,
        permission: ActionPermission,
    ) -> &mut Self {
        if let Some(prefix) = dotted_prefix(prefix.into()) {
            self.allowed_actions.prefixes.insert(prefix.clone(), ());
            update_prompt(&mut self.action_prompts.prefixes, prefix, permission);
        }
        self
    }

    /// Grants an exact canonical local or package-qualified asset URI.
    pub fn allow_asset(&mut self, uri: impl Into<SmolStr>) -> &mut Self {
        let uri = uri.into();
        if AssetUri::new(&uri).is_ok_and(|canonical| {
            canonical.scheme().is_none() && canonical.as_str() == uri.as_str()
        }) {
            self.allowed_assets.exact.insert(uri, ());
        }
        self
    }

    /// Grants a canonical local or package-qualified path and its slash-separated descendants.
    /// Scheme-qualified assets require a separate scheme grant.
    pub fn allow_asset_prefix(&mut self, prefix: impl Into<SmolStr>) -> &mut Self {
        let prefix = prefix.into();
        let path = prefix.strip_suffix('/').unwrap_or(&prefix);
        if AssetUri::new(path).is_ok_and(|uri| uri.scheme().is_none() && uri.as_str() == path)
            || path.starts_with('@')
                && !path.contains('/')
                && PackageRoots::new().insert(path).is_ok()
        {
            self.allowed_assets.prefixes.insert(path.into(), ());
        }
        self
    }

    /// Grants canonical asset URIs under a bare lowercase scheme such as `asset`.
    pub fn allow_scheme(&mut self, scheme: impl Into<SmolStr>) -> &mut Self {
        let scheme = scheme.into();
        if valid_scheme(&scheme) {
            self.allowed_schemes.insert(scheme);
        }
        self
    }

    pub(crate) fn check_asset(&self, uri: &str, span: Span) -> Checked<()> {
        if self.trusted {
            return Ok(());
        }
        self.limits
            .check(SandboxLimit::StringBytes, uri.len(), span)?;
        let canonical = AssetUri::new(uri)
            .ok()
            .filter(|canonical| canonical.as_str() == uri)
            .ok_or_else(|| {
                issue(
                    ValidationKind::Asset,
                    span,
                    format!("invalid asset `{uri}`"),
                )
            })?;
        if let Some(scheme) = canonical.scheme() {
            return self
                .allowed_schemes
                .contains(scheme)
                .then_some(())
                .ok_or_else(|| {
                    issue(
                        ValidationKind::Asset,
                        span,
                        format!("asset scheme `{scheme}` is not allowed for `{uri}`"),
                    )
                });
        }
        self.allowed_assets
            .matching(uri, '/')
            .is_some()
            .then_some(())
            .ok_or_else(|| {
                issue(
                    ValidationKind::Asset,
                    span,
                    format!("asset `{uri}` is not allowed"),
                )
            })
    }
}

impl SandboxPolicy {
    /// Computes the monotonic intersection of `self` and `policy` (never widening grants,
    /// raising limits, or weakening proven GPU surface worst-case bounds).
    pub(crate) fn intersect_policy(&self, policy: &SandboxPolicy) -> SandboxPolicy {
        let mut next = self.clone();
        next.trusted = false;
        next.allowed_namespaces
            .retain(|namespace| policy.allowed_namespaces.contains(namespace));
        next.allowed_tags = SandboxTags(next.allowed_tags.0 & policy.allowed_tags.0);
        next.readable_host_paths = next
            .readable_host_paths
            .intersect(&policy.readable_host_paths, '.');
        next.writable_host_paths = next
            .writable_host_paths
            .intersect(&policy.writable_host_paths, '.');
        next.allowed_assets = next.allowed_assets.intersect(&policy.allowed_assets, '/');
        next.allowed_schemes
            .retain(|scheme| policy.allowed_schemes.contains(scheme));
        next.allowed_actions = next.allowed_actions.intersect(&policy.allowed_actions, '.');
        next.action_prompts
            .exact
            .extend(policy.action_prompts.exact.clone());
        next.action_prompts
            .prefixes
            .extend(policy.action_prompts.prefixes.clone());
        next.parse_limits = intersect_parse_limits(next.parse_limits, policy.parse_limits);
        next.gpu_surface = match (next.gpu_surface, policy.gpu_surface) {
            (Some(prev), Some(curr)) => Some(GpuSurfaceBounds {
                attachment_extent: [
                    prev.attachment_extent[0].max(curr.attachment_extent[0]),
                    prev.attachment_extent[1].max(curr.attachment_extent[1]),
                ],
                max_scale: prev.max_scale.max(curr.max_scale),
                max_samples_per_pixel: prev.max_samples_per_pixel.max(curr.max_samples_per_pixel),
            }),
            (Some(prev), None) => Some(prev),
            (None, _) => None,
        };
        let SandboxLimits {
            max_nodes,
            max_depth,
            max_for_items,
            max_bindings,
            max_computed,
            max_expr_ops,
            max_string_bytes,
            max_patch_ops_per_batch,
            max_event_ops,
            max_style_rules,
            max_rules_per_bucket,
            max_visual_subscribers,
            max_keyframes,
            max_attribute_owners,
            max_overlays,
            max_timers,
            gpu,
        } = policy.limits;
        let previous = &mut next.limits;
        previous.max_nodes = previous.max_nodes.min(max_nodes);
        previous.max_depth = previous.max_depth.min(max_depth);
        previous.max_for_items = previous.max_for_items.min(max_for_items);
        previous.max_bindings = previous.max_bindings.min(max_bindings);
        previous.max_computed = previous.max_computed.min(max_computed);
        previous.max_expr_ops = previous.max_expr_ops.min(max_expr_ops);
        previous.max_string_bytes = previous.max_string_bytes.min(max_string_bytes);
        previous.max_patch_ops_per_batch = previous
            .max_patch_ops_per_batch
            .min(max_patch_ops_per_batch);
        previous.max_event_ops = previous.max_event_ops.min(max_event_ops);
        previous.max_style_rules = previous.max_style_rules.min(max_style_rules);
        previous.max_rules_per_bucket = previous.max_rules_per_bucket.min(max_rules_per_bucket);
        previous.max_visual_subscribers =
            previous.max_visual_subscribers.min(max_visual_subscribers);
        previous.max_keyframes = previous.max_keyframes.min(max_keyframes);
        previous.max_attribute_owners = previous.max_attribute_owners.min(max_attribute_owners);
        previous.max_overlays = previous.max_overlays.min(max_overlays);
        previous.max_timers = previous.max_timers.min(max_timers);
        previous.gpu = previous.gpu.intersect(gpu);
        next
    }
}

impl MountProfile {
    /// Creates a trusted first-party mount profile.
    pub fn trusted() -> Self {
        Self::Trusted
    }

    /// Creates a sandboxed mount profile, forcing untrusted enforcement even if `policy`
    /// had been initialized with [`SandboxPolicy::trusted`].
    pub fn sandboxed(mut policy: SandboxPolicy) -> Self {
        policy.trusted = false;
        Self::Sandboxed(Box::new(policy))
    }

    /// Reports whether this profile mounts without sandbox restrictions.
    pub fn is_trusted(&self) -> bool {
        matches!(self, Self::Trusted)
    }

    /// Returns the active sandbox policy for restricted mounts, or `None` for trusted mounts.
    pub fn sandbox_policy(&self) -> Option<&SandboxPolicy> {
        match self {
            Self::Trusted => None,
            Self::Sandboxed(policy) => Some(policy),
        }
    }

    /// Converts this profile into the equivalent [`SandboxPolicy`] representation.
    pub fn to_sandbox_policy(&self) -> SandboxPolicy {
        match self {
            Self::Trusted => SandboxPolicy::trusted(),
            Self::Sandboxed(policy) => {
                let mut cloned = (**policy).clone();
                cloned.trusted = false;
                cloned
            }
        }
    }

    /// Monotonically tightens `self` with `next`.
    ///
    /// A [`MountProfile::Sandboxed`] profile never weakens back to [`MountProfile::Trusted`],
    /// and two sandboxed profiles combine via strict monotonic policy intersection.
    pub fn tightened(&self, next: &Self) -> Self {
        match (self, next) {
            (Self::Trusted, Self::Trusted) => Self::Trusted,
            (Self::Trusted, Self::Sandboxed(curr)) => Self::sandboxed((**curr).clone()),
            (Self::Sandboxed(prev), Self::Trusted) => Self::sandboxed((**prev).clone()),
            (Self::Sandboxed(prev), Self::Sandboxed(curr)) => {
                Self::Sandboxed(Box::new(prev.intersect_policy(curr)))
            }
        }
    }
}

impl From<SandboxPolicy> for MountProfile {
    fn from(policy: SandboxPolicy) -> Self {
        if policy.trusted {
            Self::Trusted
        } else {
            Self::Sandboxed(Box::new(policy))
        }
    }
}

impl Sandbox {
    pub(crate) fn for_reload(
        previous: Option<&Self>,
        next: Option<&Self>,
    ) -> Checked<Option<Self>> {
        Self::for_bundle(
            previous,
            next.map(|sandbox| sandbox.policy.as_ref()),
            next.map(|sandbox| &sandbox.namespace),
        )
    }

    pub(crate) fn for_bundle(
        previous: Option<&Self>,
        policy: Option<&SandboxPolicy>,
        namespace: Option<&MountId>,
    ) -> Checked<Option<Self>> {
        if let Some(previous) = previous {
            if namespace.is_some_and(|namespace| namespace != &previous.namespace) {
                return Err(issue(
                    ValidationKind::Namespace,
                    Span::default(),
                    "a restricted mount cannot change namespace",
                ));
            }
            return policy
                .filter(|policy| *policy != previous.policy.as_ref())
                .map_or_else(
                    || Ok(Some(previous.clone())),
                    |policy| previous.tightened(policy).map(Some),
                );
        }
        policy.map_or(Ok(None), |policy| Self::new(policy, namespace))
    }

    pub(crate) fn check_limit(&self, kind: SandboxLimit, count: usize) -> Checked<()> {
        self.policy.limits.check(kind, count, Span::default())
    }

    pub(crate) fn check_value(&self, value: &UiValue) -> Checked<()> {
        let mut pending = smallvec::SmallVec::<[&UiValue; 8]>::from_slice(&[value]);
        while let Some(value) = pending.pop() {
            match value {
                UiValue::Str(text) => self.check_limit(SandboxLimit::StringBytes, text.len())?,
                UiValue::List(values) => {
                    self.check_limit(SandboxLimit::ForItems, values.len())?;
                    pending.extend(values.iter());
                }
                UiValue::Object(fields) => {
                    for (key, value) in fields.iter() {
                        self.check_limit(SandboxLimit::StringBytes, key.len())?;
                        pending.push(value);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) fn check_bundle_tag(&self, tags: &[CustomTagSpec], tag: &str) -> Checked<()> {
        let builtin = match tag {
            "stack" | "frame" | "flow" | "divider" | "hud_layer" | "scroll" => {
                Some(SandboxTags::BOX)
            }
            "TextInput" | "TextArea" | "rich" => Some(SandboxTags::TEXT),
            "image" => Some(SandboxTags::SPRITE),
            "canvas" | "render_slot" => Some(SandboxTags::NONE),
            _ => builtin_tag(tag).map(|spec| spec.sandbox_tag),
        };
        let custom = crate::schema::registered_tag(tags, tag).map(|spec| spec.sandbox_tag);
        if (builtin.is_some() || custom.is_some())
            && builtin
                .into_iter()
                .chain(custom)
                .all(|tag| self.policy.allowed_tags.contains(tag))
        {
            return Ok(());
        }
        Err(issue(
            ValidationKind::Tag,
            Span::default(),
            format!("tag `{tag}` is not allowed"),
        ))
    }

    pub(crate) fn bound_bundle_gpu(
        &self,
        mut demand: crate::patch::GpuAdmissionBudget,
        blur: f32,
        filter_attachments: u64,
        drag_preview: bool,
    ) -> Checked<crate::patch::GpuAdmissionBudget> {
        let span = Span::default();
        if demand.isolated_layers != 0 || demand.backdrop_blurs != 0 {
            let bounds = self
                .policy
                .gpu_surface
                .filter(|bounds| {
                    !bounds.attachment_extent.contains(&0)
                        && bounds.max_scale.is_finite()
                        && bounds.max_scale > 0.0
                })
                .ok_or_else(bundle_gpu_bounds)?;
            let radius = (f64::from(blur) * f64::from(bounds.max_scale)).ceil();
            if !radius.is_finite() || radius >= u64::MAX as f64 {
                return Err(bundle_gpu_bounds());
            }
            demand.blur_radius = radius as u64;
            let [width, height] = bounds.attachment_extent.map(u64::from);
            // Charge the capture, two ping-pong targets and every possible
            // reduction at the full rounded attachment extent. A proved radius
            // limits how many reductions can actually be requested.
            let reductions = fret_render::LayerBlur::new(blur, bounds.max_scale)
                .map_or(0, |plan| u64::from(plan.reductions()));
            let attachments =
                (1 + demand.isolated_layers * 3 + demand.backdrop_blurs * (3 + reductions))
                    .checked_add(filter_attachments)
                    .ok_or_else(bundle_gpu_bounds)?;
            demand.offscreen_samples = (width * height)
                .checked_mul(u64::from(bounds.max_samples_per_pixel.get()))
                .and_then(|samples| samples.checked_mul(attachments))
                .ok_or_else(bundle_gpu_bounds)?;
        }
        if drag_preview {
            demand = demand.combine(demand, span)?;
        }
        demand.check(self.policy.limits.gpu, span)?;
        Ok(demand)
    }

    pub(crate) fn check_bundle_surface(
        &self,
        demand: crate::patch::GpuAdmissionBudget,
        tree: &UiTree,
        surface: Option<fret_core::NodeId>,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> Checked<()> {
        if demand.offscreen_samples == 0 {
            return Ok(());
        }
        let bounds = self.policy.gpu_surface.ok_or_else(bundle_gpu_bounds)?;
        let check = |size: [f32; 2], scale: f32| {
            (scale.is_finite()
                && scale > 0.0
                && scale <= bounds.max_scale
                && size
                    .into_iter()
                    .zip(bounds.attachment_extent)
                    .all(|(value, limit)| {
                        let physical = (f64::from(value) * f64::from(scale)).ceil();
                        physical.is_finite() && physical >= 0.0 && physical <= f64::from(limit)
                    }))
            .then_some(())
            .ok_or_else(bundle_gpu_bounds)
        };
        if let Some(environment) = environment {
            check(environment.viewport.size, environment.scale)?;
        }
        if let Some(mapping) =
            surface.and_then(|surface| tree.surface_mapping(tree.interaction_root(surface)))
        {
            let (width, height) = mapping.render_surface().logical_size();
            check([width, height], mapping.scale())?;
        }
        Ok(())
    }

    fn tightened(&self, policy: &SandboxPolicy) -> Checked<Self> {
        if policy.trusted {
            return Ok(self.clone());
        }
        let next = self.policy.intersect_policy(policy);
        Self::new(&next, Some(&self.namespace))?.ok_or_else(|| {
            issue(
                ValidationKind::Namespace,
                Span::default(),
                "expected an untrusted policy",
            )
        })
    }

    accessors! {
        pub(crate) fn new(policy: &SandboxPolicy, namespace: Option<&MountId>) -> Checked<Option<Self>> = {
            if policy.trusted { return Ok(None); }
            let namespace = namespace.filter(|id| {
                id.0.split_once('.').is_some_and(|(kind, name)| {
                    matches!(kind, "mod" | "ai") && namespace_segment(name)
                }) && policy.allowed_namespaces.contains(id)
            }).ok_or_else(|| issue(ValidationKind::Namespace, Span::default(), "mount namespace is not allowed"))?;
            Ok(Some(Self { policy: Arc::new(policy.clone()), namespace: namespace.clone() }))
        };
        pub(crate) fn access(&self, store: &DataStore, name: &str, origin: PathOrigin,
            write: bool, span: Span) -> Checked<()> =
            self.access_in(store, &self.namespace, name, origin, write, span);
        /// Checks a resolved path against its mount's private storage namespace.
        pub(crate) fn access_in(&self, store: &DataStore, namespace: &MountId, name: &str, origin: PathOrigin,
            write: bool, span: Span) -> Checked<()> = {
            use PathOrigin::*;
            let visible = store.find_path(name).is_none_or(|id| {
                store.origin(id) == Some(origin) && store.privacy(id) != Some(PathPrivacy::Secret)
            });
            let allowed = match origin {
                Host => !name.starts_with("mod.") && !name.starts_with("ai.")
                    && self.policy.readable_host_paths.matching(name, '.').is_some()
                    && (!write || self.policy.writable_host_paths.matching(name, '.').is_some()),
                Local => namespace.contains(name),
                Token => !write && (namespace.contains(name) || is_system_token(name)),
                Asset => !write && binding_uri(name).is_some_and(|uri| self.policy.check_asset(uri, span).is_ok()),
            };
            let kind = if write { ValidationKind::WritePath } else { ValidationKind::ReadPath };
            (visible && allowed).then_some(()).ok_or_else(|| issue(kind, span, format!("path `{name}` is not accessible")))
        };
        pub(crate) fn action(&self, name: &str, span: Span) -> Checked<SmolStr> = {
            let name = if namespace_segment(name) { self.namespace.qualify(name) } else { name.into() };
            let allowed = self.namespace.contains(&name) && name.split('.').all(namespace_segment)
                && self.policy.allowed_actions.matching(&name, '.').is_some();
            allowed.then_some(name).ok_or_else(|| issue(ValidationKind::Action, span, "action is not allowed"))
        };
        pub(crate) fn confirmation(&self, name: &str) -> Option<&str> = {
            self.policy.allowed_actions.matching(name, '.')?;
            self.namespace.contains(name).then_some(())?;
            self.policy.action_prompts.matching(name, '.').map(SmolStr::as_str)
        };
    }

    pub(crate) fn validate_module(
        &self,
        module: &CompiledModule,
        store: &DataStore,
    ) -> Checked<()> {
        let bus = module
            .bundle()
            .and_then(|bundle| bundle.host_bus())
            .ok_or_else(|| {
                issue(
                    ValidationKind::ReadPath,
                    Span::default(),
                    "compiled bundle is missing host bus bindings",
                )
            })?;
        let externs = module.bundle_binding_names("extern", |bindings| &bindings.externs);
        let actions = module.bundle_binding_names("action", |bindings| &bindings.actions);
        let find = |names: &[&str], hash| {
            names
                .iter()
                .position(|name| fret_loader::blake3_64(name.as_bytes()) == hash)
        };
        for index in 0..bus.header.extern_count as usize {
            let Some(desc) = bus.extern_slot(index) else {
                return Err(issue(
                    ValidationKind::ReadPath,
                    Span::default(),
                    "invalid compiled extern descriptor",
                ));
            };
            let name = find(&externs, desc.key_hash)
                .map(|idx| externs[idx])
                .ok_or_else(|| {
                    issue(
                        ValidationKind::ReadPath,
                        Span::default(),
                        "missing host name for compiled extern",
                    )
                })?;
            self.access(
                store,
                name,
                PathOrigin::Host,
                desc.flags & fret_loader::EXTERN_FLAG_READONLY == 0,
                Span::default(),
            )?;
        }
        for index in 0..bus.header.action_count as usize {
            let Some(desc) = bus.action(index) else {
                return Err(issue(
                    ValidationKind::Action,
                    Span::default(),
                    "invalid compiled action descriptor",
                ));
            };
            let name = find(&actions, desc.key_hash)
                .map(|idx| actions[idx])
                .ok_or_else(|| {
                    issue(
                        ValidationKind::Action,
                        Span::default(),
                        "missing host name for compiled action",
                    )
                })?;
            self.action(name, Span::default())?;
        }
        Ok(())
    }
}

pub(crate) fn bundle_gpu_bounds() -> ValidationIssue {
    issue(
        ValidationKind::GpuBoundsUnproved,
        Span::default(),
        "bundle GPU effects require finite radius, surface extent, scale, and sample bounds",
    )
}

pub(crate) fn intersect_parse_limits(left: ParseLimits, right: ParseLimits) -> ParseLimits {
    ParseLimits::new(
        left.max_bytes.min(right.max_bytes),
        left.max_depth.min(right.max_depth),
        left.max_errors.min(right.max_errors),
    )
}
impl BlueprintDraft {
    accessors! {
        /// Takes ownership of the blueprint and pins its revision for validation.
        pub fn new(source: UiBlueprint) -> Self = Self { source: Arc::new(source) };
        /// Shares the mount's source snapshot if the mount retained one.
        pub fn from_mounted(mounted: &MountedBundle) -> Option<Self> = Some(Self { source: mounted.source()?.clone() });
        /// Borrows the pinned blueprint without consulting the live mount.
        pub fn source(&self) -> &UiBlueprint = &self.source;
        #[cfg(feature = "source")]
        /// Validates and mounts this draft without tracking deltas.
        pub fn mount(&self, tree: &mut UiTree, store: &mut DataStore, template: &str, namespace: Option<MountId>, policy: &SandboxPolicy) -> Result<MountedBundle, Vec<ValidationIssue>> =
            self.mount_with_options(tree, store, template, MountOptions { namespace, ..Default::default() }, policy);
        #[cfg(feature = "source")]
        /// Validates and mounts this draft with the requested namespace and optional delta tracking.
        pub fn mount_with_options(&self, tree: &mut UiTree, store: &mut DataStore, template: &str, options: MountOptions, policy: &SandboxPolicy) -> Result<MountedBundle, Vec<ValidationIssue>> =
            self.mount_with_tags(tree, store, template, options, policy, &[]);
        #[cfg(feature = "source")]
        /// Validates and mounts this draft with the host's registered extension tags.
        pub fn mount_with_tags(&self, tree: &mut UiTree, store: &mut DataStore, template: &str, options: MountOptions,
            policy: &SandboxPolicy, custom_tags: &[CustomTagSpec]) -> Result<MountedBundle, Vec<ValidationIssue>> =
            Sandbox::new(policy, options.namespace.as_ref()).and_then(|sandbox| {
                mount_internal(tree, store, self.source.clone(), template, options, custom_tags, sandbox)
            }).map_err(|issue| vec![issue]);
        #[cfg(feature = "source")]
        /// Validates and mounts this draft under an explicit [`MountProfile`].
        pub fn mount_with_profile(&self, tree: &mut UiTree, store: &mut DataStore, template: &str, options: MountOptions,
            profile: &MountProfile, custom_tags: &[CustomTagSpec]) -> Result<MountedBundle, Vec<ValidationIssue>> = {
            let policy = profile.to_sandbox_policy();
            self.mount_with_tags(tree, store, template, options, &policy, custom_tags)
        };
        /// Applies a policy change atomically under an explicit [`MountProfile`].
        pub fn apply_with_profile(&self, tree: &mut UiTree, store: &mut DataStore, mounted: &mut MountedBundle,
            profile: &MountProfile) -> Result<(), Vec<ValidationIssue>> = {
            self.apply(tree, store, mounted, &profile.to_sandbox_policy())
        };
        /// Tightens the policy of a mount for this draft's source revision.
        pub fn apply(&self, tree: &mut UiTree, store: &mut DataStore, mounted: &mut MountedBundle,
            policy: &SandboxPolicy) -> Result<(), Vec<ValidationIssue>> = {
            let mut stage = || -> Checked<()> {
                mounted.ensure_mounted(store)?;
                let Some(module) = mounted.module().filter(|module| std::ptr::eq(&*self.source, module.documents())) else {
                    return Err(issue(ValidationKind::StaleDraft, Span::default(), "draft source has changed"));
                };
                let sandbox = Sandbox::for_bundle(mounted.sandbox(), Some(policy), mounted.namespace())?;
                if sandbox.as_ref() != mounted.sandbox() {
                    let mut program = CompiledModule::clone(module);
                    program.set_sandbox(sandbox);
                    mounted.reload_module(tree, store, Arc::new(program))?;
                }
                Ok(())
            };
            stage().map_err(|issue| vec![issue])
        };
    }
}
