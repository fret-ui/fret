//! Retained App mounting and frame-boundary Mod publication.

mod anatomy;
mod attachments;
mod build;
pub(crate) mod choreography;
mod controls;

mod slots;
use slots::Slots;
mod dirty;
pub(crate) mod events;
mod identity;
mod inspection;
mod keyboard;
mod localize;
mod material;
mod motion;
mod overlay;
mod paint;
mod pools;
mod portal_binding;
pub use inspection::VirtualViewportSummary;
pub use portal_binding::AnchorPlacementOverrides;
mod ports;
mod presentation_reload;
mod queries;
mod reflection;
mod reload;
pub(crate) mod resources;
mod scroll_queries;
pub use reflection::{BundleAction, BundleEntryPort, BundleExtern, UnseededExtern};
#[cfg(all(test, feature = "source"))]
mod retirement_tests;
mod rom;
pub(crate) mod row_pool;
mod style;
pub use style::{LowerFault, LowerFaultKind};
mod lifecycle;
mod tables;
use lifecycle::{AttachMode, NodeLifecycle, RetireMode};
mod token_readback;
mod typography;
mod virtual_window;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use fret_core::{
    ActionId, ModFrameUsage, ModRuntimeId, NodeId, NodeKind, NodeStyle, TreeId, UiTree,
    WriteBinding,
    layout::ContainerTopology,
    runtime::{ModRuntimeState, ModRuntimeUsage, ThemeContextId, ThemeScopeDiff, ThemeScopeId},
    semantics::SemanticsNode,
};
use fret_loader::{
    BundleRole, ControlWrapDesc, DOMAIN_PKGID, EXTERN_FLAG_READONLY, EntryPortDesc, EntryPortKind,
    ExternSlotDesc, LoadError, MaterialParamLayout, MountProfile, PoolRelocationBase,
    StaticAdmissionSummary, blake3_64, blake3_128_domain, check_mod_admission_and_semver,
};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::patch::{GpuAdmissionBudget, VirtualAdapterSnapshot, VirtualAdapters, VirtualRevision};
use crate::sandbox::{
    Sandbox, SandboxLimit, SandboxPolicy, ValidationKind, bundle_gpu_bounds, issue,
};
use crate::{
    DataStore, PathId, SurfaceEnvironment, UiValue,
    store::{DroppedMounts, MountToken, StoreId, next_id},
};
use crate::{MountId, PathOrigin, SourceSpan};

use super::{BundleError, FretBundle, ModArchive, MountLimitResource, vm};

pub use material::BundleMaterialBinding;
use pools::Pools;
pub(crate) use ports::ControllerOutputs;
pub(crate) use reload::{
    BundleReconcile, BundleReplacement, ReconcileAdmission, ReconcileMode, ReloadImpact,
    ReloadInputSeats,
};
pub(crate) use reload::{PreparedReload, ThemeTopology};

pub(crate) fn theme_scope_quota() -> BundleError {
    rom::QUOTA.into()
}
pub(crate) use reload::{BundleCandidate, PreparedBundleUpdate};
use rom::{Binding, INVALID, QUOTA, Templates};

/// Default runaway expansion guard for trusted Apps, applied separately to nodes and frames.
pub const DEFAULT_MAX_MOUNT_NODES: usize = 262_144;

/// Conservative ceiling for explicit App budgets. Control change records reserve the high
/// bit of a `u32` index for liveness. This leaves room for staging and ordinal arithmetic
/// on 32-bit hosts too. The ABI's 15-bit type IDs do not index retained nodes.
pub const MAX_CONFIGURABLE_MOUNT_NODES: usize = 4_194_304;

// Preserve the original ceiling even for unusually permissive sandbox policies.
const MAX_SANDBOX_MOUNT_NODES: usize = 32_768;

fn mount_node_limit(configured: Option<usize>, sandbox: Option<&SandboxPolicy>) -> usize {
    let ceiling = sandbox
        .filter(|policy| !policy.is_trusted())
        .map_or(MAX_CONFIGURABLE_MOUNT_NODES, |policy| {
            policy.limits.max_nodes.min(MAX_SANDBOX_MOUNT_NODES)
        });
    configured.unwrap_or(DEFAULT_MAX_MOUNT_NODES).min(ceiling)
}

/// Host inputs to an App mount. All paths must belong to the supplied `DataStore`.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct BundleMountOptions<'a> {
    /// Attach the mounted root to this existing node, if supplied.
    pub parent: Option<NodeId>,
    /// Candidate host paths for binding `extern` keys by their ABI hash.
    pub extern_paths: &'a [PathId],
    /// Host action names admitted for this mount, matched against the action table.
    pub actions: &'a [&'a str],
    /// Controller and extension tag definitions supplied by the host.
    pub tags: &'a [crate::patch::TagSpec],
    /// Initial values for named component input parameters.
    pub parameters: &'a [(&'a str, UiValue)],
    /// Permit omitted required entry arguments in a partial preview. Supplied arguments
    /// still undergo name, duplicate, and type checks. Defaults to `false`.
    pub allow_incomplete_parameters: bool,
    /// Host record field names in exact compiler-declared ordinal order, keyed by bundle type ID.
    /// The host may also supply record values as ordinal `UiValue::List` values.
    pub record_fields: &'a [(u16, &'a [&'a str])],
    /// Trusted package identifier used to check Mod target identity.
    pub package: Option<&'a str>,
    /// Exported token schema names, matched against the hashes in 0x04.
    pub schema_names: &'a [&'a str],
    /// Hashes of inherited lexical themes, in ascending order of precedence.
    #[doc(hidden)]
    pub inherited_row_themes: &'a [u64],
    #[doc(hidden)]
    pub row_context: Option<&'a crate::patch::ThemeStack>,
    /// Optional host binding hash pin from generated host bindings.
    pub host_schema_hash: Option<[u8; 16]>,
    /// Surface inputs for `$view` and `$env`, supplied explicitly by the host.
    pub environment: Option<SurfaceEnvironment>,
    /// Seat roles the host makes available to authored scopes.
    pub input_roles: &'a [(SmolStr, fret_core::SeatId)],
    /// Seat whose input prompts and deferred focus requests this entry presents.
    pub presentation_seat: fret_core::SeatId,
    /// Host-resolved textures, keyed by verified asset digest.
    pub textures: &'a [([u8; 16], fret_render::TextureId)],
    /// Decoded vector icons, keyed by verified `AssetRef<Icon>` digest.
    pub icons: &'a [([u8; 16], fret_render::Icon)],
    /// Static fallbacks for `icon://name` paths when the store has no published icon.
    /// Duplicate names use the last supplied icon. Store publications take precedence.
    pub named_icons: &'a [(&'a str, fret_render::Icon)],
    /// Host fallback cursor icons, keyed by verified `AssetRef<Cursor>` digest.
    pub cursors: &'a [([u8; 16], fret_core::CursorIcon)],
    /// Host material bindings matched against the App's reflected layouts by name.
    pub materials: &'a [BundleMaterialBinding],
    /// Host snapshots for declared `@virtual` adapters, indexed by extern name.
    pub virtual_adapters: Option<&'a VirtualAdapters>,
    /// Maximum cached dynamic-height row measurements per `@virtual` window (`None` = 4096).
    /// Active mounted/visible rows are never evicted while live; offscreen rows are evicted
    /// farthest-first whenever the total cached count exceeds this cap (`0` = no offscreen cache).
    pub virtual_measured_capacity: Option<usize>,
    /// Independent caps on retained nodes and component/loop frames. `None` uses
    /// [`DEFAULT_MAX_MOUNT_NODES`]. Zero rejects the root. Values are clamped to
    /// [`MAX_CONFIGURABLE_MOUNT_NODES`]. Sandboxed mounts also retain their 32,768
    /// ceiling and the policy's `limits.max_nodes`, whichever is lower.
    pub max_mount_nodes: Option<usize>,
    /// Host resource and signature policy for Mods attached to this App.
    pub profile: MountProfile,
    /// Capability and resource policy for a restricted App mount.
    pub sandbox: Option<&'a SandboxPolicy>,
    /// Namespace admitted by the sandbox policy for this App mount.
    pub namespace: Option<&'a MountId>,
    /// Retains published public property values for host inspection and change tracking.
    pub capture_properties: bool,
}

impl<'a> BundleMountOptions<'a> {
    /// Sets the per-mount expansion guard without changing Mod admission or sandbox grants.
    #[must_use]
    pub fn with_max_mount_nodes(mut self, max: usize) -> Self {
        self.max_mount_nodes = Some(max);
        self
    }

    /// Returns the cold mount limit. Reloads also retain any stricter prior sandbox policy.
    pub fn effective_max_mount_nodes(&self) -> usize {
        mount_node_limit(self.max_mount_nodes, self.sandbox)
    }

    /// Configures optional host inputs for the mount.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Supplies the candidate paths used to resolve declared externs.
    #[must_use]
    pub fn with_extern_paths(mut self, paths: &'a [PathId]) -> Self {
        self.extern_paths = paths;
        self
    }

    /// Admits these host action names for the mount.
    #[must_use]
    pub fn with_actions(mut self, actions: &'a [&'a str]) -> Self {
        self.actions = actions;
        self
    }

    /// Supplies host controller and extension tag definitions.
    #[must_use]
    pub fn with_tags(mut self, tags: &'a [crate::patch::TagSpec]) -> Self {
        self.tags = tags;
        self
    }

    /// Sets the initial values of named entry parameters.
    #[must_use]
    pub fn with_parameters(mut self, parameters: &'a [(&'a str, UiValue)]) -> Self {
        self.parameters = parameters;
        self
    }

    /// Supplies the field names for host record types in declaration order.
    #[must_use]
    pub fn with_record_fields(mut self, record_fields: &'a [(u16, &'a [&'a str])]) -> Self {
        self.record_fields = record_fields;
        self
    }

    /// Supplies the names of exported token schemas.
    #[must_use]
    pub fn with_schema_names(mut self, schema_names: &'a [&'a str]) -> Self {
        self.schema_names = schema_names;
        self
    }

    /// Supplies the host's named input seats.
    #[must_use]
    pub fn with_input_roles(mut self, input_roles: &'a [(SmolStr, fret_core::SeatId)]) -> Self {
        self.input_roles = input_roles;
        self
    }

    /// Supplies host-resolved textures keyed by asset digest.
    #[must_use]
    pub fn with_textures(mut self, textures: &'a [([u8; 16], fret_render::TextureId)]) -> Self {
        self.textures = textures;
        self
    }

    /// Supplies mount-local vector fallbacks keyed by logical name.
    #[must_use]
    pub fn with_named_icons(mut self, icons: &'a [(&'a str, fret_render::Icon)]) -> Self {
        self.named_icons = icons;
        self
    }

    /// Supplies host fallback cursors keyed by asset digest.
    #[must_use]
    pub fn with_cursors(mut self, cursors: &'a [([u8; 16], fret_core::CursorIcon)]) -> Self {
        self.cursors = cursors;
        self
    }

    /// Supplies the host material bindings for reflected App layouts.
    #[must_use]
    pub fn with_materials(mut self, materials: &'a [BundleMaterialBinding]) -> Self {
        self.materials = materials;
        self
    }

    /// Supplies the initial values of the presenting surface's `$view` and `$env` tokens.
    #[must_use]
    pub fn with_environment(mut self, environment: SurfaceEnvironment) -> Self {
        self.environment = Some(environment);
        self
    }

    /// Supplies the host adapter snapshots for authored virtual loops.
    #[must_use]
    pub fn with_virtual_adapters(mut self, adapters: &'a VirtualAdapters) -> Self {
        self.virtual_adapters = Some(adapters);
        self
    }

    /// Configures the per-window dynamic measurement cache capacity for `@virtual` loops.
    /// Active mounted/visible rows are always retained while live; offscreen measurements are
    /// evicted farthest-first once total cached entries exceed `capacity` (`0` disables offscreen
    /// retention; default is `4096`).
    #[must_use]
    pub fn with_virtual_measured_capacity(mut self, capacity: usize) -> Self {
        self.virtual_measured_capacity = Some(capacity);
        self
    }
}

#[derive(Clone, Copy)]
struct InitialSurface(Option<NodeId>);

fn spawn_root(tree: &mut UiTree) -> NodeId {
    tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.topology = Some(ContainerTopology::Stack);
            style.pointer_filter = fret_core::PointerFilter::IgnoreSelf;
        }),
    )
}

/// Result of attempting to add a Mod to a mounted App.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModMount {
    pub(crate) id: Option<ModRuntimeId>,
    pub(crate) stale_parts: usize,
}

impl ModMount {
    /// Reports a mount registration and the number of skipped export parts.
    pub const fn new(id: Option<ModRuntimeId>, stale_parts: usize) -> Self {
        Self { id, stale_parts }
    }

    crate::macros::accessors! {
        /// Live quota ledger registration, if any part or theme was admitted.
        pub [const] fn id(&self) -> Option<ModRuntimeId> = self.id;
        /// Number of absent export parts skipped with `W601`.
        pub [const] fn stale_parts(&self) -> usize = self.stale_parts;
    }

    crate::macros::refinements! {
        [const] fn with_stale_parts(stale_parts: usize);
    }

    /// Returns the soft degradation diagnostic when at least one target disappeared.
    pub fn diagnostic_code(&self) -> Option<&'static str> {
        (self.stale_parts != 0).then_some("W601")
    }
}

#[derive(Debug)]
struct External {
    path: PathId,
    descriptor: ExternSlotDesc,
    contract: crate::store::Extern,
}

#[derive(Debug, Clone)]
pub(crate) struct ExternType {
    bundle: FretBundle,
    record_fields: Arc<BTreeMap<u16, Vec<SmolStr>>>,
    ty: u16,
    hash: u64,
}

impl PartialEq for ExternType {
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash
    }
}

impl Eq for ExternType {}

// Compare the verified type graphs independently of bundle-local ordinals.
// Reload and Mod imports both cross this boundary.
fn same_type(old: &FretBundle, old_ty: u16, new: &FretBundle, new_ty: u16) -> bool {
    match_type_graph(old, old_ty, new, new_ty, |_, _| true)
}

fn match_type_graph(
    old: &FretBundle,
    old_ty: u16,
    new: &FretBundle,
    new_ty: u16,
    mut pair: impl FnMut(u16, u16) -> bool,
) -> bool {
    use fret_loader::{FIRST_NOMINAL_TYPE_ID, NULLABLE_TYPE_BIT};
    if old_ty & !NULLABLE_TYPE_BIT < FIRST_NOMINAL_TYPE_ID {
        return old_ty == new_ty && old.is_valid_type(old_ty) && new.is_valid_type(new_ty);
    }
    let mut checked = BTreeSet::new();
    let mut pending = vec![(old_ty, new_ty)];
    while let Some((left, right)) = pending.pop() {
        if !checked.insert((left, right)) {
            continue;
        }
        let left_base = left & !NULLABLE_TYPE_BIT;
        let right_base = right & !NULLABLE_TYPE_BIT;
        if (left ^ right) & NULLABLE_TYPE_BIT != 0 {
            return false;
        }
        if left_base < FIRST_NOMINAL_TYPE_ID || right_base < FIRST_NOMINAL_TYPE_ID {
            if left != right {
                return false;
            }
            continue;
        }
        if old.nominal_kind(left) != new.nominal_kind(right)
            || !pair(left_base, right_base)
            || old.child_count(left) != new.child_count(right)
        {
            return false;
        }
        for field in 0..old.child_count(left).unwrap_or_default() {
            match (old.child_type(left, field), new.child_type(right, field)) {
                (Some(left), Some(right)) => pending.push((left, right)),
                (None, None) => (),
                _ => return false,
            }
        }
    }
    true
}

impl ExternType {
    fn underlying_type(&self) -> u16 {
        self.ty & !fret_loader::NULLABLE_TYPE_BIT
    }

    fn storage_kind(&self) -> Option<crate::ValueKind> {
        use crate::ValueKind;
        use fret_loader::*;
        match self.underlying_type() {
            TY_BOOL_ID => Some(ValueKind::Bool),
            TY_INT_ID => Some(ValueKind::I64),
            ty if self.bundle.nominal_kind(ty) == Some(NominalTypeKind::KeyedTable) => {
                Some(ValueKind::U64)
            }
            TY_U64_ID => Some(ValueKind::U64),
            TY_NUMBER_ID | TY_RATIO_ID | TY_RATIO_SCALE_ID | TY_ANGLE_ID | TY_DURATION_ID => {
                Some(ValueKind::F64)
            }
            TY_STRING_ID => Some(ValueKind::Str),
            TY_COLOR_ID => Some(ValueKind::Color),
            TY_LENGTH_ID | TY_SIZE_SPEC_ID => Some(ValueKind::Length),
            _ => None,
        }
    }

    pub(crate) fn accepts_kind(&self, kind: crate::ValueKind) -> bool {
        use crate::ValueKind;
        use fret_loader::*;
        if let Some(storage) = self.storage_kind()
            && kind != ValueKind::Null
        {
            return storage == kind;
        }
        let ty = self.underlying_type();
        match kind {
            ValueKind::Null => self.ty & NULLABLE_TYPE_BIT != 0,
            ValueKind::U64 => {
                matches!(
                    ty,
                    TY_ASSET_ICON_ID
                        | TY_ASSET_IMAGE_ID
                        | TY_ASSET_CUE_ID
                        | TY_ASSET_FONT_ID
                        | TY_ASSET_CURSOR_ID
                ) || self.bundle.nominal_kind(ty) == Some(NominalTypeKind::Enum)
            }
            ValueKind::List => matches!(
                self.bundle.nominal_kind(ty),
                Some(
                    NominalTypeKind::List
                        | NominalTypeKind::Struct
                        | NominalTypeKind::Tuple
                        | NominalTypeKind::Enum
                )
            ),
            ValueKind::Object => self.bundle.nominal_kind(ty) == Some(NominalTypeKind::Struct),
            ValueKind::Vec2 => vm::vector_width(&self.bundle, ty) == Some(2),
            ValueKind::Vec3 => vm::vector_width(&self.bundle, ty) == Some(3),
            ValueKind::Vec4 => vm::vector_width(&self.bundle, ty) == Some(4),
            _ => false,
        }
    }

    pub(crate) fn accepts_value(&self, value: &UiValue) -> bool {
        vm::accepts_ui(
            &self.bundle,
            &events::RecordFields(&self.record_fields),
            self.ty,
            value,
        )
    }

    /// Check an existing scalar leaf in an admitted container. A change to the
    /// aggregate shape or an enum discriminator needs full budget and variant checks.
    pub(crate) fn accepts_scalar_patch(
        &self,
        steps: &[crate::ValueStep<'_>],
        old: &UiValue,
        value: &UiValue,
    ) -> Option<bool> {
        use crate::ValueStep;
        use fret_loader::{NULLABLE_TYPE_BIT, NominalTypeKind};

        if [old, value]
            .iter()
            .any(|leaf| matches!(leaf, UiValue::List(_) | UiValue::Object(_)))
        {
            return None;
        }
        let mut ty = self.ty;
        for step in steps {
            let parent = ty & !NULLABLE_TYPE_BIT;
            let ordinal = match (self.bundle.nominal_kind(parent)?, step) {
                (NominalTypeKind::List, ValueStep::Index(_)) => 0,
                (NominalTypeKind::Struct | NominalTypeKind::Tuple, ValueStep::Index(index)) => {
                    *index
                }
                (NominalTypeKind::Struct | NominalTypeKind::Tuple, ValueStep::Field(name)) => self
                    .record_fields
                    .get(&parent)?
                    .iter()
                    .position(|key| key.as_str() == *name)?,
                _ => return None,
            };
            ty = self
                .bundle
                .child_type(parent, u16::try_from(ordinal).ok()?)?;
        }
        Some(vm::accepts_ui(
            &self.bundle,
            &events::RecordFields(&self.record_fields),
            ty,
            value,
        ))
    }
}

#[derive(Debug, Default)]
struct HostBus {
    externs: BTreeMap<u16, External>,
    actions: BTreeMap<u32, ActionId>,
    action_keys: BTreeMap<SmolStr, ActionId>,
    action_prompts: FxHashMap<ActionId, SmolStr>,
    marker_actions: BTreeMap<u64, ActionId>,
    ports: Vec<EntryPortDesc>,
    controls: Vec<ControlWrapDesc>,
    materials: Vec<MaterialParamLayout>,
    material_bindings: BTreeMap<SmolStr, BundleMaterialBinding>,
    outputs: BTreeMap<u16, u16>,
}

/// Weak identity of the program that supplied a controller's current bindings.
/// Structural updates keep this identity. Loading a different program changes it.
#[doc(hidden)]
pub struct ControllerRevision(ProgramIdentity);

enum ProgramIdentity {
    Source(std::sync::Weak<crate::patch::CompiledModule>),
    Binary(super::bundle::BundleImage),
}

impl std::fmt::Debug for ControllerRevision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ControllerRevision").finish_non_exhaustive()
    }
}

impl MountedBundle {
    #[doc(hidden)]
    pub fn controller_revision(&self) -> ControllerRevision {
        ControllerRevision(match self.module() {
            Some(module) => ProgramIdentity::Source(Arc::downgrade(module)),
            None => ProgramIdentity::Binary(self.bundle.program.image_ref()),
        })
    }

    #[doc(hidden)]
    pub fn matches_controller_revision(&self, revision: &ControllerRevision) -> bool {
        match (&revision.0, self.module()) {
            (ProgramIdentity::Source(previous), Some(module)) => {
                previous.as_ptr() == Arc::as_ptr(module)
            }
            (ProgramIdentity::Binary(previous), None) => previous.matches(&self.bundle.program),
            _ => false,
        }
    }
}

/// A store registration follows its owning scope through replacement and rollback.
#[derive(Debug)]
pub(crate) struct MountRegistration {
    pub(crate) token: MountToken,
    pub(crate) dropped: std::sync::Weak<DroppedMounts>,
}

impl MountRegistration {
    fn gpu(store: &mut DataStore, tree: &UiTree) -> Result<Self, BundleError> {
        let token = MountToken(next_id());
        let namespace = MountId(smol_str::format_smolstr!("bundle-gpu.{}", token.0));
        let dropped = store
            .register_mount(tree.id(), token, &namespace)
            .ok_or(INVALID)?;
        Ok(Self { token, dropped })
    }
}

impl Drop for MountRegistration {
    fn drop(&mut self) {
        if let Some(dropped) = self.dropped.upgrade() {
            dropped.push(self.token, std::iter::empty());
        }
    }
}

fn extern_declarations<'a>(
    bundle: &'a FretBundle,
    rom: &Templates,
) -> Result<BTreeMap<u16, (&'a str, u16)>, LoadError> {
    let mut types = BTreeMap::new();
    for id in &rom.globals {
        let owner = &rom.owners[id];
        let decl = &owner.records[0];
        if decl.tag != rom::EXTERN {
            continue;
        }
        let name = bundle.string(owner.name).ok_or(INVALID)?;
        let mut bindings = owner.refs(decl);
        let binding = bindings.next().ok_or(INVALID)?;
        let dag = bundle.dag(binding.dag).ok_or(INVALID)?;
        let slot = binding.slot.ok_or(INVALID)?;
        let mut sources = dag.sources();
        let source = sources.next().ok_or(INVALID)?;
        if bindings.next().is_some()
            || sources.next().is_some()
            || source.opcode != fret_loader::OP_LOAD_EXTERN
            || source.a != slot
            || source.ty != dag.result_ty
            || types.insert(slot, (name, source.ty)).is_some()
        {
            return Err(INVALID);
        }
    }
    Ok(types)
}

impl HostBus {
    fn bind(
        image: (&FretBundle, &rom::Templates),
        entry: &str,
        owner: &rom::Owner,
        store: &mut DataStore,
        options: (BundleMountOptions<'_>, Option<&Sandbox>),
        record_fields: &Arc<BTreeMap<u16, Vec<SmolStr>>>,
        previous: Option<&Self>,
    ) -> Result<Self, BundleError> {
        let (bundle, rom) = image;
        let (opts, sandbox) = options;
        let bus = bundle.host_bus().ok_or(INVALID)?;
        let mut bound = Self::default();
        let mut externs = extern_declarations(bundle, rom)?;
        for index in 0..bus.header.extern_count as usize {
            let descriptor = bus.extern_slot(index).ok_or(INVALID)?;
            let explicitly_bound = opts
                .extern_paths
                .iter()
                .filter_map(|&path| Some((path, store.resolve_path(path)?)))
                .find(|(_, name)| blake3_64(name.as_bytes()) == descriptor.key_hash());
            if let Some((path, name)) = explicitly_bound {
                let read_only = descriptor.flags() & EXTERN_FLAG_READONLY != 0;
                if let Some(sandbox) = sandbox {
                    let span = SourceSpan::default();
                    sandbox
                        .access(store, name, PathOrigin::Host, !read_only, span)
                        .map_err(BundleError::Sandbox)?;
                    if let Some(value) = store.public_value(path) {
                        sandbox.check_value(value).map_err(BundleError::Sandbox)?;
                    }
                }
                let slot = u16::try_from(descriptor.slot_id()).map_err(|_| QUOTA)?;
                let (_, ty) = externs.remove(&slot).ok_or(INVALID)?;
                let contract = crate::store::Extern {
                    read_only,
                    bundle_type: ExternType {
                        bundle: bundle.clone(),
                        record_fields: Arc::clone(record_fields),
                        ty,
                        hash: descriptor.type_layout_hash(),
                    },
                };
                let replacing = previous
                    .is_some_and(|bus| bus.externs.values().any(|extern_| extern_.path == path));
                if !store.can_bind_bundle_extern(path, &contract, replacing) {
                    return Err(BundleError::ExternConflict(name.into()));
                }
                bound.externs.insert(
                    slot,
                    External {
                        path,
                        descriptor,
                        contract,
                    },
                );
            }
        }
        for name in opts.actions {
            let hash = blake3_64(name.as_bytes());
            let desc = (0..bus.header.action_count as usize)
                .find_map(|i| bus.action(i).filter(|desc| desc.key_hash() == hash));
            if let Some(desc) = desc {
                let qualified = match sandbox {
                    Some(sandbox) => sandbox
                        .action(name, SourceSpan::default())
                        .map_err(BundleError::Sandbox)?,
                    None => SmolStr::new(*name),
                };
                let id = store.action_interner_mut().intern(&qualified);
                bound.actions.insert(desc.action_id(), id);
                bound.action_keys.insert(SmolStr::new(*name), id);
                if let Some(prompt) = sandbox.and_then(|sandbox| sandbox.confirmation(&qualified)) {
                    bound.action_prompts.insert(id, prompt.into());
                }
                if desc.payload_byte_size() == 0 {
                    bound.marker_actions.insert(hash, id);
                }
            }
        }
        if !bound.action_prompts.is_empty() {
            bound.check_direct_actions(bundle, rom)?;
        }
        for index in 0..bus.header.control_wrap_count as usize {
            bound.controls.push(bus.control_wrap(index).ok_or(INVALID)?);
        }
        for index in 0..bus.header.material_count as usize {
            bound.materials.push(bus.material(index).ok_or(INVALID)?);
        }
        for binding in opts.materials {
            binding.check_source(store)?;
            if bound
                .material_bindings
                .insert(binding.name.clone(), binding.clone())
                .is_some()
            {
                return Err(mount_error("E410", "duplicate host material binding"));
            }
        }
        for port in bundle.entry_descriptors(owner, entry)? {
            if port.port_kind() == EntryPortKind::Out {
                let output = owner
                    .children(0)
                    .filter(|(_, body)| body.tag == rom::COMPONENT_BODY)
                    .flat_map(|(body, _)| owner.children(body))
                    .filter(|(_, record)| record.tag == rom::OUT)
                    .flat_map(|(_, record)| owner.refs(record))
                    .find(|binding| {
                        bundle
                            .string(binding.name)
                            .is_some_and(|name| blake3_64(name.as_bytes()) == port.port_name_hash())
                    })
                    .and_then(|binding| binding.slot)
                    .ok_or(INVALID)?;
                bound.outputs.insert(port.port_id(), output);
            }
            bound.ports.push(port);
        }
        Ok(bound)
    }

    fn marker_action(&self, name: &str) -> Option<ActionId> {
        self.marker_actions
            .get(&blake3_64(name.as_bytes()))
            .copied()
    }

    fn check_direct_actions(
        &self,
        bundle: &FretBundle,
        rom: &Templates,
    ) -> Result<(), BundleError> {
        let needs_confirmation = |key: &str| {
            self.action_keys
                .get(key)
                .is_some_and(|id| self.action_prompts.contains_key(id))
        };
        let denied = || {
            BundleError::Sandbox(issue(
                ValidationKind::Action,
                SourceSpan::default(),
                "a shortcut or motion marker cannot emit an action requiring confirmation",
            ))
        };
        for owner in rom.owners.values() {
            for frame in &owner.frames {
                for (_, record) in owner.children(frame.record) {
                    if record.tag == rom::EMIT
                        && bundle.string(record.symbol).is_some_and(needs_confirmation)
                    {
                        return Err(denied());
                    }
                }
            }
            if owner
                .records
                .first()
                .is_some_and(|record| record.tag == rom::KEYMAP)
            {
                for binding in owner
                    .bindings
                    .iter()
                    .filter(|binding| bundle.string(binding.name) == Some("action"))
                {
                    let key = rom::literal(bundle, binding.dag).and_then(|constant| {
                        let super::bundle::ConstantValue::String(text) = constant.value else {
                            return None;
                        };
                        let start = text.byte_offset();
                        str::from_utf8(
                            bundle
                                .text_bytes()
                                .get(start..start.checked_add(text.len as usize)?)?,
                        )
                        .ok()
                    });
                    if key.is_none_or(needs_confirmation) {
                        return Err(denied());
                    }
                }
            }
        }
        Ok(())
    }
}

fn verify_sandbox_image(
    bundle: &FretBundle,
    rom: &Templates,
    options: BundleMountOptions<'_>,
    sandbox: &Sandbox,
) -> Result<(), BundleError> {
    use fret_loader::SectionKind;

    let check = |limit, count| {
        sandbox
            .check_limit(limit, count)
            .map_err(BundleError::Sandbox)
    };
    let count = |kind| {
        bundle
            .section_entry(kind)
            .map_or(0, |entry| entry.elem_count)
    };
    for index in 0..count(SectionKind::StringAndSymPool) {
        let text = bundle.string(index).ok_or(INVALID)?;
        check(SandboxLimit::StringBytes, text.len())?;
    }
    for id in 0..bundle.asset_count() {
        let path = bundle
            .string(bundle.asset(id).ok_or(INVALID)?.path_id)
            .ok_or(INVALID)?;
        sandbox
            .policy
            .check_asset(path, SourceSpan::default())
            .map_err(BundleError::Sandbox)?;
    }
    for (_, value) in options.parameters {
        sandbox.check_value(value).map_err(BundleError::Sandbox)?;
    }
    let bindings = count(SectionKind::FlatExprDag);
    check(SandboxLimit::Bindings, bindings as usize)?;
    for id in 0..bindings {
        check(
            SandboxLimit::ExprOps,
            bundle.dag(id).ok_or(INVALID)?.reg_types.len(),
        )?;
    }
    let mut nodes = 0;
    let mut computed = 0;
    let mut styles = 0;
    let mut stops = 0;
    for owner in rom.owners.values() {
        for (index, record) in owner.records.iter().enumerate() {
            match record.tag {
                rom::NODE if record.flags & rom::NODE_COMPONENT == 0 => {
                    nodes += 1;
                    check(SandboxLimit::Nodes, nodes)?;
                    let tag = bundle.string(record.symbol).ok_or(INVALID)?;
                    sandbox
                        .check_bundle_tag(options.tags, tag)
                        .map_err(BundleError::Sandbox)?;
                }
                rom::COMPUTED => {
                    computed += 1;
                    check(SandboxLimit::Computed, computed)?;
                }
                rom::SKIN | rom::WHEN => {
                    styles += 1;
                    check(SandboxLimit::StyleRules, styles)?;
                    check(SandboxLimit::RulesPerBucket, styles)?;
                }
                rom::FRAME => {
                    stops += 1;
                    check(SandboxLimit::Keyframes, stops)?;
                }
                rom::ON => {
                    let body = owner.records.get(index + 1..record.end).ok_or(INVALID)?;
                    check(
                        SandboxLimit::EventOps,
                        body.iter()
                            .filter(|step| {
                                matches!(
                                    step.tag,
                                    rom::SET | rom::EMIT | rom::IF_HANDLER | rom::MATCH_HANDLER
                                )
                            })
                            .count(),
                    )?;
                }
                _ => {}
            }
        }
        if owner.records.iter().any(|record| {
            record.tag == rom::DIRECTIVE_ATTACHMENT
                && bundle.string(record.symbol) == Some("material")
        }) || owner
            .bindings
            .iter()
            .any(|binding| bundle.string(binding.name) == Some("material"))
        {
            sandbox
                .policy
                .allowed_tags
                .require_material(SourceSpan::default())
                .map_err(BundleError::Sandbox)?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct BundleEffects {
    isolation: bool,
    fade: bool,
    paint: bool,
    polygon: bool,
    rounded: bool,
    overlay: bool,
    drag: bool,
    skin: bool,
    motion: bool,
    blur: f32,
    scrim_blur: f32,
    spatial_blur: f32,
    unproved_shadow: bool,
    spatial_filters: u64,
}

impl BundleEffects {
    fn consider(&mut self, bundle: &FretBundle, binding: Binding) -> Result<(), BundleError> {
        use super::bundle::ConstantValue::Bits;
        use fret_loader::*;

        let constant = || {
            let constant = rom::literal(bundle, binding.dag)?;
            let Bits(bits) = constant.value else {
                return None;
            };
            Some((constant.ty, bits))
        };
        let may_enable =
            |off: &str| constant().is_none_or(|(_, bits)| bits != blake3_64(off.as_bytes()));
        let name = bundle.string(binding.name).ok_or(INVALID)?;
        match name {
            "isolation" => self.isolation |= may_enable("auto"),
            "blend_mode" => {
                self.isolation |= may_enable("src_over");
                self.spatial_filters += u64::from(constant().is_none_or(|(_, bits)| {
                    matches!(
                        fret_loader::schema::BlendModeKeyword::from_hash(bits),
                        Some(
                            fret_loader::schema::BlendModeKeyword::SrcIn
                                | fret_loader::schema::BlendModeKeyword::Difference
                                | fret_loader::schema::BlendModeKeyword::Exclusion
                        )
                    )
                }));
            }
            "mask" => self.isolation |= may_enable("none"),
            "drop_shadow" => {
                let active = constant().is_none_or(|(ty, _)| ty != TY_NULL_LITERAL);
                self.isolation |= active;
                self.spatial_filters += u64::from(active) * 11;
                if active {
                    let bound = static_blur_upper_bound_px(bundle, binding.dag);
                    // Keep the existing minimum reservation for unproved shadows,
                    // but never treat that reservation as proof of a ceiling.
                    self.unproved_shadow |= bound.is_none();
                    self.spatial_blur = self.spatial_blur.max(bound.unwrap_or(64.0));
                }
            }
            "filter_blur" => {
                let radius = static_blur_upper_bound_px(bundle, binding.dag)
                    .ok_or_else(|| BundleError::Sandbox(bundle_gpu_bounds()))?;
                self.isolation |= radius > 0.0;
                self.spatial_blur = self.spatial_blur.max(radius);
                self.spatial_filters += u64::from(radius > 0.0) * 9;
            }
            "opacity" => {
                self.fade |= constant()
                    .is_none_or(|(ty, bits)| ty != TY_NUMBER_ID || f64::from_bits(bits) < 1.0)
            }
            "bg" | "bg_image" | "outline" | "box_shadow" | "border_color" | "@material:" => {
                self.paint = true
            }
            "clip_path" => self.polygon |= constant().is_none_or(|(ty, _)| ty != TY_NULL_LITERAL),
            "radius"
            | "radius_top_start"
            | "radius_top_end"
            | "radius_bottom_end"
            | "radius_bottom_start" => {
                self.rounded |=
                    constant().is_none_or(|(_, bits)| f32::from_bits(bits as u32) > 0.0);
            }
            "layer" | "@portal:to" => self.overlay = true,
            "drag_preview" => self.drag = true,
            "skin" => self.skin = true,
            "@animation:track" | "@transition:prop" => self.motion = true,
            "backdrop_blur" => {
                let radius = static_blur_upper_bound_px(bundle, binding.dag)
                    .ok_or_else(|| BundleError::Sandbox(bundle_gpu_bounds()))?;
                self.blur = self.blur.max(radius);
            }
            "scrim_blur" => {
                let radius = static_blur_upper_bound_px(bundle, binding.dag)
                    .ok_or_else(|| BundleError::Sandbox(bundle_gpu_bounds()))?;
                self.scrim_blur = self.scrim_blur.max(radius);
            }
            _ => {}
        }
        Ok(())
    }

    fn combine(&mut self, other: Self) {
        let Self {
            isolation,
            fade,
            paint,
            polygon,
            rounded,
            overlay,
            drag,
            skin,
            motion,
            blur,
            scrim_blur,
            spatial_blur,
            unproved_shadow,
            spatial_filters,
        } = other;
        self.isolation |= isolation;
        self.fade |= fade;
        self.paint |= paint;
        self.polygon |= polygon;
        self.rounded |= rounded;
        self.overlay |= overlay;
        self.drag |= drag;
        self.skin |= skin;
        self.motion |= motion;
        self.blur = self.blur.max(blur);
        self.scrim_blur = self.scrim_blur.max(scrim_blur);
        self.spatial_blur = self.spatial_blur.max(spatial_blur);
        self.unproved_shadow |= unproved_shadow;
        self.spatial_filters = self.spatial_filters.saturating_add(spatial_filters);
    }
}

/// The loader verifies topological register order. Track a nonnegative px
/// ceiling for lengths, and the blur field for shadow record constructors.
fn static_blur_upper_bound_px(bundle: &FretBundle, id: u32) -> Option<f32> {
    use super::bundle::ConstantValue::Bits;
    use fret_loader::{schema::text_shadow_record::BLUR_4, *};

    let dag = bundle.dag(id)?;
    let ops = dag.ops.as_chunks::<8>().0;
    let mut bounds = [None::<f32>; MAX_DAG_LEN];
    for (i, &[code, flags, al, ah, bl, bh, cl, ch]) in ops.iter().enumerate() {
        let a = u16::from_le_bytes([al, ah]);
        let b = u16::from_le_bytes([bl, bh]);
        let c = u16::from_le_bytes([cl, ch]);
        let bound = |r: u16| bounds[usize::from(r)];
        let pair = |x, y| bound(x).zip(bound(y));
        let length = dag.reg_types[i] == TY_LENGTH_ID;
        bounds[i] = match (code, flags & 7) {
            (OP_CONST_SCALAR, _) => {
                let value = bundle.constant(dag.const_base.checked_add(u32::from(a))?)?;
                match (value.ty, value.value) {
                    (TY_NULL_LITERAL, _) => Some(0.0),
                    (TY_LENGTH_ID, Bits(bits)) => {
                        match ((bits >> 32) as u32, f32::from_bits(bits as u32)) {
                            (LEN_TAG_PX, v) if v.is_finite() => Some(v.max(0.0)),
                            (LEN_TAG_DP, 0.0) => Some(0.0),
                            _ => None,
                        }
                    }
                    _ => None,
                }
            }
            // SELECT stores the predicate in c. PHI stores the branch index there.
            (OP_SELECT | OP_PHI_MERGE, _) => pair(a, b).map(|(x, y)| x.max(y)),
            // Fret clamp(lo, value, hi) evaluates max(lo, min(value, hi)).
            (OP_PURE_CLAMP, 7) if length => pair(a, c).map(|(lo, hi)| lo.max(hi)),
            (OP_PURE_ARITH | OP_PURE_CLAMP, 3) if length => pair(a, b).and_then(|(x, y)| match c {
                ARITH_MIN => Some(x.min(y)),
                ARITH_MAX => Some(x.max(y)),
                ARITH_ADD if (x + y).is_finite() => Some(x + y),
                _ => None,
            }),
            (OP_MAKE_COMPOSITE, 6) if BLUR_4 == 0 => bound(b),
            (OP_MAKE_COMPOSITE, 2 | 3) if usize::from(c) == BLUR_4 => bound(b),
            (OP_MAKE_COMPOSITE, 3) => bound(a),
            _ => None,
        };
    }
    bounds[ops.len().checked_sub(1)?]
}

#[derive(Debug, Clone, Copy)]
struct Guard {
    tier: u8,
    auto_disabled_gate: bool,
    instance: usize,
    dag: u32,
    sense: bool,
}

#[derive(Debug, Clone)]
struct Property {
    capture: style::Capture,
    binding: Binding,
    instance: usize,
    guards: SmallVec<[Guard; 2]>,
    directive: Option<usize>,
}

#[derive(Debug)]
struct Retained {
    local_hud_scale: f32,
    effective_hud_scale: f32,
    wire: fret_loader::WireAttachment,
    node: NodeId,
    identity: identity::NodeIdentity,
    record: u32,
    tag: SmolStr,
    wrapped_symbol: Option<u32>,
    part_name: Option<SmolStr>,
    self_part: Option<SmolStr>,
    input_role: Option<SmolStr>,
    host_slot: Option<SmolStr>,
    host_container: bool,
    registered_tag: Option<std::num::NonZeroU32>,
    direct: style::DirectPlan,
    initial: Option<Arc<style::InitialPlan>>,
    positional: bool,
    keyed_row: bool,
    structural_branch: bool,
    row_structural_branch: bool,
    defaults: std::sync::Arc<NodeDefaults>,
    writebacks: NodeWritebacks,
    instance: usize,
    parent: Option<usize>,
    theme_parent: Option<usize>,
    props: Vec<Property>,
    features: dirty::Features,
    visual_sources: Vec<style::VisualSource>,
    gates: SmallVec<[Guard; 2]>,
    theme_scope: Option<ThemeScopeId>,
    themes: SmallVec<[u64; 4]>,
    theme_context: u16,
    parts: SmallVec<[(u64, u64); 1]>,
    portal_host: bool,
    secret: bool,
    visible: bool,
    exiting: bool,
    transform: bool,
    gradient: bool,
    material: bool,
    text_reveal_mask: u16,
    media_mask: u16,
    authored_pseudo_mask: fret_core::PseudoState,
    authored_semantics_mask: u32,
    authored_display: Option<fret_core::layout::DisplayMode>,
    projected_text_hash: Option<u64>,
    motion: Option<Box<motion::Projection>>,
    host_slot_style: Option<Box<NodeStyle>>,
}

#[derive(Debug)]
struct NodeDefaults {
    kind: NodeKind,
    style: NodeStyle,
    semantics: Option<SemanticsNode>,
    editor: Option<fret_core::text::TextEditConfig>,
    scroll_container: bool,
    scroll_view: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum WriteTarget {
    Extern(PathId),
    State { instance: usize, slot: u16 },
    Backing { instance: usize, slot: u16 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WriteChannel {
    target: WriteTarget,
    commit: fret_core::CommitPolicy,
    fields: SmallVec<[crate::store::ValueField; 2]>,
}

// Empty on most primitives. Store only a slice pointer in the hot record.
type NodeWritebacks = Box<[(SmolStr, WriteChannel)]>;

#[derive(Clone, Copy)]
enum LiveBinding {
    Value {
        binding: Binding,
        theme_parent: Option<usize>,
    },
    Context {
        slot: u16,
        source: usize,
        theme_parent: Option<usize>,
        binding: Binding,
    },
}

#[derive(Clone, Copy)]
struct ParameterBinding {
    read_only: bool,
    source: usize,
    theme_parent: Option<usize>,
    slot: u16,
    binding: Binding,
}

#[derive(Default)]
struct Instance {
    inactive_fills: Vec<usize>,
    owner: u16,
    identity: build::SiteIdentity,
    state_scope: usize,
    lexical_parent: Option<usize>,
    caller: Option<(usize, usize)>,
    theme_parent: Option<usize>,
    values: FxHashMap<u16, UiValue>,
    contexts: FxHashMap<u16, UiValue>,
    parameters: FxHashMap<u16, UiValue>,
    loop_inputs: Option<build::LoopInputs>,
    handles: FxHashMap<u64, (SmolStr, NodeId)>,
    provided: SmallVec<[u16; 4]>,
    host_parameters: SmallVec<[u16; 4]>,
    channels: BTreeMap<u16, WriteChannel>,
    live_bindings: Vec<LiveBinding>,
    actuals: Vec<ParameterBinding>,
}

impl Instance {
    fn bind_handle(&mut self, name: SmolStr, node: NodeId) {
        self.handles
            .insert(fret_loader::blake3_64(name.as_bytes()), (name, node));
    }

    fn named_handle(&self, name: &str) -> Option<NodeId> {
        let (authored, node) = self.handles.get(&fret_loader::blake3_64(name.as_bytes()))?;
        (authored == name).then_some(*node)
    }
}

#[derive(Debug)]
struct ModLayer {
    id: ModRuntimeId,
    archive: ModArchive,
    bundle: FretBundle,
    rom: Templates,
    pools: Pools,
    imports: BTreeMap<u16, (u16, u16)>,
    table_imports: BTreeMap<u16, u16>,
    mod_to_host_types: BTreeMap<u16, u16>,
    overrides: Vec<rom::Override>,
    counts: PoolRelocationBase,
    summary: StaticAdmissionSummary,
    base: PoolRelocationBase,
    previous_usage: StaticAdmissionSummary,
    previous_schema_count: u16,
    dynamic: BTreeMap<u32, ModRuntimeUsage>,
    node_usage: FxHashMap<NodeId, ModFrameUsage>,
    usage: Option<ModFrameUsage>,
    active: bool,
}

struct CandidateImage {
    effective_max_mount_nodes: usize,
    rom: Arc<Templates>,
    pools: Arc<Pools>,
    virtual_sources: Arc<BTreeMap<u16, build::VirtualSource>>,
    record_fields: Arc<BTreeMap<u16, Vec<SmolStr>>>,
    bus: HostBus,
    sandbox: Option<Sandbox>,
    root: NodeId,
    end: PoolRelocationBase,
    schema_count: u16,
}

pub(crate) mod host_binding;
mod host_theme;
pub use host_theme::HostThemePatch;
pub(crate) use host_theme::RootStyle;

struct EntryInputs {
    namespace: MountId,
    name: SmolStr,
    parameters: Vec<(SmolStr, UiValue)>,
    allow_incomplete_parameters: bool,
    schema_names: Vec<SmolStr>,
    package_name: Option<SmolStr>,
}

/// A verified App instantiated in one tree and one data store.
pub struct MountedBundle {
    host: MountHostState,
    bundle: Box<MountedImage>,
    scratch: MountScratch,
}

#[derive(Default)]
struct StagedVirtual {
    adapters: Option<Box<VirtualAdapters>>,
    dirty: bool,
}

/// Host bindings, leases and observation history outlive a tree image.
struct MountHostState {
    tree: TreeId,
    store: StoreId,
    lifetime: Arc<()>,
    source_mount: Option<Box<crate::patch::SourceMount>>,
    reload_impact: Option<Box<crate::patch::PatchImpactReport>>,
    inputs: MountInputs,
    sandbox_gpu_lease: Option<MountRegistration>,
    environment: Option<SurfaceEnvironment>,
    host_environment: Option<SurfaceEnvironment>,
    mods: Vec<ModLayer>,
    mod_frame_usage: Vec<ModFrameUsage>,
    mod_removals: Option<fret_core::RemovalCursor>,
    staged_virtual: StagedVirtual,
    binding_mount: Option<MountToken>,
    lower_faults: style::LowerFaults,
    motion_faults: [usize; 2],
    virtual_adapters: VirtualAdapters,
}

/// Options that can be renegotiated together by an admitted replacement.
struct MountInputs {
    capture_properties: bool,
    entry: EntryInputs,
    profile: MountProfile,
    host_schema_pin: Option<[u8; 16]>,
    input_roles: Vec<(SmolStr, fret_core::SeatId)>,
    role_generations: BTreeMap<SmolStr, u64>,
    presentation_seat: fret_core::SeatId,
    presentation_seat_generation: u64,
    seat_generations: BTreeMap<fret_core::SeatId, u64>,
    textures: BTreeMap<[u8; 16], fret_render::TextureId>,
    icons: BTreeMap<[u8; 16], fret_render::Icon>,
    named_icons: BTreeMap<SmolStr, fret_render::Icon>,
    cursors: BTreeMap<[u8; 16], fret_core::CursorIcon>,
    package: Option<[u8; 16]>,
    virtual_measured_capacity: Option<usize>,
    max_mount_nodes: Option<usize>,
    effective_max_mount_nodes: usize,
}

/// Compiled and retained state with a single publication lifetime.
pub(super) enum ColdSecret {
    /// Initial secret string evaluated before `activate_events` moves it to `DataStore::SecretSlot`.
    Initial(zeroize::Zeroizing<String>),
    /// Non-string initial secret value held only until `activate_events`.
    InitialValue(UiValue),
    /// Surviving `PathPrivacy::Secret` slot in `DataStore` during reload/scoped candidate staging.
    Surviving(PathId),
}

// Bulk schema access is for admission. Projection uses the linked slot instead.
struct MountedTags {
    entries: Vec<crate::patch::TagSpec>,
    #[cfg(test)]
    slice_reads: std::sync::atomic::AtomicUsize,
}

impl std::ops::Deref for MountedTags {
    type Target = [crate::patch::TagSpec];

    fn deref(&self) -> &Self::Target {
        #[cfg(test)]
        self.slice_reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        &self.entries
    }
}

struct MountedImage {
    row_admission: Option<row_pool::RowAdmissionState>,
    prior_indices: Option<Arc<reload::PriorIndices>>,
    program: FretBundle,
    rom: Arc<Templates>,
    pools: Arc<Pools>,
    root: NodeId,
    bus: HostBus,
    nodes: Slots<Retained>,
    lifecycle: NodeLifecycle,
    instances: Slots<Instance>,
    port_schedule: ports::Schedule,
    secret_targets: BTreeMap<WriteTarget, usize>,
    cold_secrets: BTreeMap<WriteTarget, ColdSecret>,
    structural_reads: BTreeSet<WriteTarget>,
    structural_theme_schemas: [u64; 4],
    structural_paths: BTreeSet<PathId>,
    has_structure: bool,
    branches: Slots<build::Branch>,
    scopes: Slots<build::StructureScope>,
    boundaries: build::Boundaries,
    free: build::Members,
    dormant_children: FxHashSet<u64>,
    loop_reads: BTreeSet<WriteTarget>,
    loop_revisions: BTreeMap<PathId, Option<u64>>,
    loop_dags: Slots<build::LoopRead>,
    structure_environment: Option<SurfaceEnvironment>,
    structure_direction: fret_core::Direction,
    virtual_sources: Arc<BTreeMap<u16, build::VirtualSource>>,
    virtual_revisions: BTreeMap<SmolStr, Option<VirtualRevision>>,
    virtual_windows: BTreeMap<SmolStr, SmallVec<[build::VirtualWindow; 1]>>,
    // Spares have no occupant, lease or public row metadata. Their frame and
    // retained ordinals belong to this image and expire with it.
    virtual_spares: FxHashMap<(SmolStr, usize), Vec<reload::SpareSlot>>,
    parked_frames: FxHashSet<usize>,
    structural_virtual_rows: BTreeSet<usize>,
    virtual_budgets: BTreeMap<usize, BTreeMap<SmolStr, crate::patch::WindowBudget>>,
    // Physical roots survive parking. Inspection gates access through live_node_index.
    virtual_row_roots: BTreeMap<usize, build::VirtualRowRoot>,
    structure_generation: u64,
    root_style: RootStyle,
    inherited_row_themes: SmallVec<[u64; 4]>,
    globals: FxHashMap<u16, UiValue>,
    record_fields: Arc<BTreeMap<u16, Vec<SmolStr>>>,
    tags: MountedTags,
    admitted_outputs: Arc<FxHashSet<(SmolStr, SmolStr, u16)>>,
    sandbox: Option<Sandbox>,
    sandbox_surface: Option<NodeId>,
    sandbox_gpu: GpuAdmissionBudget,
    sandbox_retained_gpu: GpuAdmissionBudget,
    motion_generation: u64,
    choreography: Vec<choreography::Declaration>,
    end: PoolRelocationBase,
    usage: StaticAdmissionSummary,
    schema_count: u16,
}

/// Reusable working storage. Image-indexed observations are rebased on commit.
#[derive(Default)]
struct MountScratch {
    updating_theme: bool,
    updating_environment: bool,
    children_dirty: bool,
    // Only present on intermediate candidates. Their controller anatomy is incomplete.
    deferred_parts: Vec<usize>,
    staged_text_hashes: SmallVec<[(NodeId, u64); 4]>,
    property_scratch: Vec<inspection::PropertySample>,
    motion_scratch: motion::Projection,
    preview_paint: Vec<fret_core::MotionSampleLease>,
    // Transactional admission takes a shared mount reference. Only checkout of
    // reusable buffers needs synchronization. Accepted plans own their buffers.
    skin_cascade: Mutex<SmallVec<[style::SkinCascade; 1]>>,
    keyed: ScratchPool<reload::KeyedLoopScratch>,
    window: ScratchPool<reload::VirtualUpdateScratch>,
    scoped_tree: Option<reload::ScopeScratch>,
    row_exits: Vec<reload::RowExit>,
    exit_removals: Vec<NodeId>,
    closing_layers: SmallVec<[NodeId; 4]>,
    presence_changes: SmallVec<[NodeId; 4]>,
    event_values: SmallVec<[ports::ProbeSlot; 8]>,
    computed_readbacks_dirty: SmallVec<[u16; 4]>,
    computed_faults: FxHashMap<u16, vm::VmFault>,
    token_readbacks: token_readback::Readbacks,
    branch_probe: ports::BranchProbe,
    last_flush_nodes: usize,
    #[cfg(test)]
    full_projections: usize,
    #[cfg(test)]
    direct_nodes: usize,
}

trait ScratchBuffer: Default {
    const RETAINED: usize = 2;
    fn clear_on_return(&mut self);
}

fn recycle_buffer<T>(pool: &Mutex<SmallVec<[T; 1]>>, value: T, limit: usize) {
    let mut buffers = pool.lock().unwrap_or_else(PoisonError::into_inner);
    if buffers.len() < limit {
        buffers.push(value);
    }
}

struct LocalScratch<'a, T: ScratchBuffer> {
    pool: &'a Mutex<SmallVec<[T; 1]>>,
    value: T,
}

impl<'a, T: ScratchBuffer> LocalScratch<'a, T> {
    fn checkout(pool: &'a Mutex<SmallVec<[T; 1]>>) -> Self {
        let value = pool.lock().unwrap_or_else(PoisonError::into_inner).pop();
        Self {
            pool,
            value: value.unwrap_or_default(),
        }
    }
}

impl<T: ScratchBuffer> Drop for LocalScratch<'_, T> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            self.value.clear_on_return();
            recycle_buffer(self.pool, std::mem::take(&mut self.value), T::RETAINED);
        }
    }
}

type ScratchBuffers<T> = Arc<Mutex<SmallVec<[Box<T>; 1]>>>;

#[derive(Default)]
struct ScratchPool<T> {
    buffers: OnceLock<ScratchBuffers<T>>,
}

struct ScratchLease<T: ScratchBuffer> {
    buffers: ScratchBuffers<T>,
    buffer: Option<Box<T>>,
}

impl<T: ScratchBuffer> ScratchPool<T> {
    fn checkout(&self) -> ScratchLease<T> {
        let buffers = self.buffers.get_or_init(Default::default);
        let buffer = buffers.lock().unwrap_or_else(PoisonError::into_inner).pop();
        ScratchLease {
            buffers: Arc::clone(buffers),
            buffer: Some(buffer.unwrap_or_default()),
        }
    }
}

impl<T: ScratchBuffer> Drop for ScratchLease<T> {
    fn drop(&mut self) {
        if !std::thread::panicking()
            && let Some(mut buffer) = self.buffer.take()
        {
            buffer.clear_on_return();
            recycle_buffer(&self.buffers, buffer, T::RETAINED);
        }
    }
}

impl std::fmt::Debug for MountedBundle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MountedBundle")
            .field("root", &self.bundle.root)
            .field("node_count", &self.bundle.nodes.len())
            .field("mod_count", &self.host.mods.len())
            .finish_non_exhaustive()
    }
}

pub(super) enum ScopedCandidate {
    Ready(Box<MountedBundle>),
    NonIsolated {
        #[cfg(all(test, feature = "source"))]
        staged_nodes: usize,
    },
}

impl FretBundle {
    #[cfg(feature = "source")]
    pub(crate) fn source_global_names(&self) -> Result<Vec<(u16, &str)>, LoadError> {
        let rom = Templates::read(self)?;
        let mut names: Vec<_> = rom
            .globals
            .iter()
            .filter_map(|id| {
                let owner = rom.owners.get(id)?;
                matches!(owner.records.first()?.tag, rom::STATE | rom::COMPUTED)
                    .then(|| Some((*id, self.string(owner.name)?)))
                    .flatten()
            })
            .collect();
        names.sort_unstable_by_key(|(id, _)| *id);
        Ok(names)
    }

    fn check_app_header(&self, options: BundleMountOptions<'_>) -> Result<(), BundleError> {
        for (name, _) in options.named_icons {
            resources::validate_icon_name(name).map_err(|_| mount_error("E410", "invalid named_icons key: expected a nonempty, trimmed name without NUL or icon:// prefix"))?;
        }
        let header = self.header();
        if header.role != BundleRole::App
            || options
                .host_schema_hash
                .is_some_and(|hash| hash != header.binding_hash)
        {
            return Err(LoadError::BindingOrVersionMismatch.into());
        }
        Ok(())
    }

    pub(crate) fn entries(&self) -> Result<BTreeMap<SmolStr, u16>, BundleError> {
        Ok(Templates::read(self)?.entries)
    }

    pub(crate) fn validate_row_template_sites(
        &self,
        sites: impl IntoIterator<Item = (u16, u32)>,
    ) -> Result<(), BundleError> {
        let rom = Templates::read(self)?;
        for (owner, record) in sites {
            if !rom
                .owners
                .get(&owner)
                .and_then(|owner| owner.records.get(record as usize))
                .is_some_and(|record| record.tag == rom::NODE)
            {
                return Err(mount_error(
                    "E410",
                    "row-template mapping does not identify a ROM node",
                ));
            }
        }
        Ok(())
    }

    #[cfg(feature = "source")]
    pub(crate) fn rom_node_sites(&self) -> Result<Vec<(u16, u32)>, BundleError> {
        let rom = Templates::read(self)?;
        let mut sites = Vec::new();
        for (&owner_id, owner) in &rom.owners {
            for (index, record) in owner.records.iter().enumerate() {
                if record.tag == rom::NODE
                    && let Ok(record_index) = u32::try_from(index)
                {
                    sites.push((owner_id, record_index));
                }
            }
        }
        Ok(sites)
    }

    /// Instantiates one named App entry into the store and the retained tree.
    pub fn mount(
        &self,
        entry: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        options: BundleMountOptions<'_>,
    ) -> Result<MountedBundle, BundleError> {
        self.mount_on_surface(entry, tree, store, options, None)
    }

    pub(crate) fn mount_on_surface(
        &self,
        entry: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        options: BundleMountOptions<'_>,
        surface: Option<NodeId>,
    ) -> Result<MountedBundle, BundleError> {
        if options.sandbox.is_some() {
            return tree.defer_observer_invalidations(|tree| {
                self.mount_on_surface_impl(entry, tree, store, options, surface)
            });
        }
        self.mount_on_surface_impl(entry, tree, store, options, surface)
    }

    fn mount_on_surface_impl(
        &self,
        entry: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        options: BundleMountOptions<'_>,
        surface: Option<NodeId>,
    ) -> Result<MountedBundle, BundleError> {
        store.reap_dropped_mounts();
        let checkpoint = store.action_interner().checkpoint();
        let host_environment = options.environment;
        let presenting_surface = surface
            .or(options.parent)
            .map(|node| tree.interaction_root(node));
        let environment = presenting_surface
            .and_then(|surface| store.surface_environment(tree.id(), surface))
            .or(host_environment);
        let mut mount = self.mount_candidate_with_state(
            entry,
            (tree, store),
            BundleMountOptions {
                environment,
                ..options
            },
            None,
            None,
            Some(InitialSurface(presenting_surface)),
        )?;
        mount.host.host_environment = host_environment;
        mount.bundle.sandbox_surface = surface;
        let cold_publish = tree.with_style_reconciliation(|tree| {
            reload::MountCommitPipeline::publish_cold(&mut mount, tree, store)
        });
        if let Err(error) = cold_publish {
            mount.forget_choreography(store);
            mount.remove_sandbox_gpu_lease(store);
            let _ = tree.remove_subtree(mount.bundle.root);
            store.action_interner_mut().rollback(checkpoint);
            return Err(error);
        }
        mount.scratch.presence_changes.clear();
        Ok(*mount)
    }

    fn mount_candidate(
        &self,
        entry: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        options: BundleMountOptions<'_>,
        previous: Option<(&MountedBundle, BundleReconcile<'_>)>,
    ) -> Result<Box<MountedBundle>, BundleError> {
        self.mount_candidate_with_state(entry, (tree, store), options, previous, None, None)
    }

    fn mount_scoped_candidate(
        &self,
        entry: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        options: BundleMountOptions<'_>,
        previous: (&MountedBundle, BundleReconcile<'_>),
    ) -> Result<ScopedCandidate, BundleError> {
        self.mount_candidate_outcome(entry, (tree, store), options, Some(previous), None, None)
    }

    fn mount_candidate_with_state(
        &self,
        entry: &str,
        (tree, store): (&mut UiTree, &mut DataStore),
        options: BundleMountOptions<'_>,
        prior: Option<(&MountedBundle, BundleReconcile<'_>)>,
        row_seed: Option<&mut row_pool::RowSeed<'_>>,
        initial: Option<InitialSurface>,
    ) -> Result<Box<MountedBundle>, BundleError> {
        match self.mount_candidate_outcome(
            entry,
            (tree, store),
            options,
            prior,
            row_seed,
            initial,
        )? {
            ScopedCandidate::Ready(mounted) => Ok(mounted),
            ScopedCandidate::NonIsolated { .. } => Err(rom::INVALID.into()),
        }
    }

    fn mount_candidate_outcome(
        &self,
        entry: &str,
        (tree, store): (&mut UiTree, &mut DataStore),
        options: BundleMountOptions<'_>,
        prior: Option<(&MountedBundle, BundleReconcile<'_>)>,
        row_seed: Option<&mut row_pool::RowSeed<'_>>,
        initial: Option<InitialSurface>,
    ) -> Result<ScopedCandidate, BundleError> {
        self.check_app_header(options)?;
        let previous = prior.map(|(mount, _)| mount);
        let sandbox = Sandbox::for_bundle(
            previous.and_then(|mount| mount.bundle.sandbox.as_ref()),
            options.sandbox,
            options.namespace,
        )
        .map_err(BundleError::Sandbox)?;
        let same_image = previous.filter(|mount| self.same_image(&mount.bundle.program));
        let rom = if let Some(prior) = same_image {
            Arc::clone(&prior.bundle.rom)
        } else {
            Arc::new(Templates::read(self)?)
        };
        let owner = rom
            .entry(self, entry)
            .ok_or_else(|| mount_error("E408", "entry component is missing"))?;
        let id = owner.id;
        if let Some(sandbox) = &sandbox {
            verify_sandbox_image(self, &rom, options, sandbox)?;
        }
        // Resolve once against the intersection with the prior policy, even when a
        // reload omits it. Keep the requested option separately for replay and comparison.
        let mut effective_max_mount_nodes = mount_node_limit(
            options.max_mount_nodes,
            sandbox.as_ref().map(|s| s.policy.as_ref()),
        );
        if let Some((current, reconcile)) = prior
            && !reconcile.mode.replaces_image()
        {
            effective_max_mount_nodes = effective_max_mount_nodes.min(current.max_mount_nodes());
        }
        MountLimitResource::Nodes.check(1, effective_max_mount_nodes)?;
        let record_fields = Arc::new(
            options
                .record_fields
                .iter()
                .map(|&(ty, names)| (ty, names.iter().map(|name| SmolStr::new(*name)).collect()))
                .collect(),
        );
        if initial.is_some() || prior.is_some_and(|(_, reconcile)| reconcile.mode.replaces_image())
        {
            self.check_entry_parameters(&rom, owner, entry, options, &record_fields)?;
        }
        let base = PoolRelocationBase::default();
        let pools = if let Some(prior) = same_image.filter(|prior| {
            prior
                .host
                .inputs
                .entry
                .schema_names
                .iter()
                .map(SmolStr::as_str)
                .eq(options.schema_names.iter().copied())
        }) {
            Arc::clone(&prior.bundle.pools)
        } else {
            let pools = Pools::read(self, &rom, options.schema_names, true)?;
            pools.verify_bindings(
                rom.owners.values().flat_map(|owner| &owner.bindings),
                base,
                &BTreeMap::new(),
            )?;
            Arc::new(pools)
        };
        let end = base.checked_advance(pools.counts)?;
        let schema_count = pools.schema_count;
        let virtual_sources = if let Some(prior) = same_image {
            Arc::clone(&prior.bundle.virtual_sources)
        } else {
            Arc::new(build::virtual_sources(self, &rom)?)
        };
        let checkpoint = store.action_interner().checkpoint();
        let bus = match HostBus::bind(
            (self, &rom),
            entry,
            owner,
            store,
            (options, sandbox.as_ref()),
            &record_fields,
            previous.map(|mount| &mount.bundle.bus),
        ) {
            Ok(bus) => bus,
            Err(error) => {
                store.action_interner_mut().rollback(checkpoint);
                return Err(error);
            }
        };
        let staging_surface = initial.filter(|_| sandbox.is_some() && store.has_gpu_limits());
        let anchor = options.parent.unwrap_or_default();
        let mut staging = staging_surface
            .as_ref()
            .map(|_| reload::MountCommitPipeline::new_staging(tree, store, anchor));
        let root = spawn_root(staging.as_deref_mut().unwrap_or(tree));
        let mut live_root = staging.is_none().then_some(root);
        let mut mounted = self.new_candidate(
            tree,
            store,
            entry,
            options,
            prior,
            CandidateImage {
                effective_max_mount_nodes,
                rom,
                pools,
                virtual_sources,
                record_fields,
                bus,
                sandbox,
                root,
                end,
                schema_count,
            },
        );
        let result = (|| {
            if let Some(parent) = options.parent.filter(|_| mounted.bundle.sandbox.is_none()) {
                tree.append_child(parent, root).map_err(tree_error)?;
            }
            if initial.is_some() {
                mounted.bundle.structure_direction = staging.as_ref().map_or_else(
                    || {
                        reload::MountCommitPipeline::direction(
                            tree,
                            store,
                            options.parent.unwrap_or(root),
                        )
                    },
                    |staging| staging.root_direction(),
                );
            }
            let outcome = mounted.instantiate(
                (staging.as_deref_mut().unwrap_or(tree), store),
                id,
                options.parameters,
                options.input_roles,
                prior,
                row_seed,
            )?;
            if matches!(outcome, build::InstantiationOutcome::NonIsolated { .. }) {
                return Ok(outcome);
            }
            if previous.is_none() {
                mounted.check_sandbox_expansion()?;
                mounted.bundle.sandbox_gpu = mounted.preflight_sandbox_gpu()?;
                mounted.check_sandbox_surface(tree, options.parent, options.environment)?;
                if let (Some(InitialSurface(surface)), Some(staging)) = (staging_surface, &staging)
                {
                    mounted.prepare_sandbox_gpu(
                        None,
                        tree,
                        store,
                        surface.unwrap_or_default(),
                        GpuAdmissionBudget::default(),
                    )?;
                    let scope_count = mounted
                        .bundle
                        .nodes
                        .iter()
                        .filter(|node| node.theme_scope.is_some())
                        .count();
                    if !tree.reserve_theme_scope_replacement(scope_count, |_| false) {
                        return Err(QUOTA.into());
                    }
                    mounted.bundle.root = spawn_root(tree);
                    live_root = Some(mounted.bundle.root);
                    mounted.publish_initial_nodes(staging, tree, store)?;
                }
                mounted.install_sandbox_scope(tree)?;
            } else if prior.is_some_and(|(_, reconcile)| reconcile.restricted_interaction) {
                tree.set_mount_interaction_limits(
                    root,
                    Arc::downgrade(&mounted.host.lifetime),
                    usize::MAX,
                    usize::MAX,
                )
                .map_err(sandbox_interaction_error)?;
            }
            if let Some(parent) = options.parent.filter(|_| mounted.bundle.sandbox.is_some()) {
                tree.append_child(parent, mounted.bundle.root)
                    .map_err(tree_error)?;
            }
            if prior.is_some_and(|(_, r)| r.scopes.is_some_and(|s| s.entering.is_some())) {
                // The delta is projected once, after its slots have joined the live mount.
                return Ok(build::InstantiationOutcome::Complete);
            }
            mounted.install_shortcuts(tree, store)?;
            let defer_display = prior.is_some_and(|(old, r)| {
                !r.mode.replaces_image()
                    && !r.window_only
                    && old.host.mods.is_empty()
                    && mounted.bundle.sandbox.is_none()
                    && mounted.bundle.virtual_windows.is_empty()
                    && mounted.bundle.lifecycle.structure.portal_sites.is_empty()
                    && mounted
                        .bundle
                        .lifecycle
                        .structure
                        .decorator_sites
                        .is_empty()
                    && !mounted.bundle.program.reads_containers()
            });
            mounted.refresh_candidate(tree, store, defer_display)?;
            mounted.refresh_virtual_geometry(tree, store)?;
            mounted.link_choreography(tree, store)?;
            mounted.install_layout_scopes(tree, store, previous)?;
            if prior.is_none_or(|(_, reconcile)| reconcile.scopes.is_none())
                && mounted.supports_scoped_structure()
            {
                mounted.scratch.scoped_tree = previous
                    .and_then(|mount| mount.scratch.scoped_tree.clone())
                    .or_else(|| Some(reload::ScopeScratch::default()));
            }
            Ok::<_, BundleError>(build::InstantiationOutcome::Complete)
        })();
        match result {
            Ok(build::InstantiationOutcome::Complete) => Ok(ScopedCandidate::Ready(mounted)),
            Ok(build::InstantiationOutcome::NonIsolated {
                #[cfg(all(test, feature = "source"))]
                staged_nodes,
            }) => {
                // Partial scoped staging aborted on the first non-isolated construct;
                // tear down staged nodes and roll back interned actions so no half-built
                // bundle can ever escape or undergo anatomy validation.
                if let Some(root) = live_root {
                    let _ = tree.remove_subtree(root);
                }
                mounted.remove_sandbox_gpu_lease(store);
                store.action_interner_mut().rollback(checkpoint);
                Ok(ScopedCandidate::NonIsolated {
                    #[cfg(all(test, feature = "source"))]
                    staged_nodes,
                })
            }
            Err(error) => {
                if let Some(root) = live_root {
                    let _ = tree.remove_subtree(root);
                }
                mounted.remove_sandbox_gpu_lease(store);
                store.action_interner_mut().rollback(checkpoint);
                Err(error)
            }
        }
    }

    // Keep the large value constructed by Box::new in a frame that has returned
    // by the time the candidate starts instantiating its templates.
    #[inline(never)]
    fn new_candidate(
        &self,
        tree: &UiTree,
        store: &DataStore,
        entry: &str,
        options: BundleMountOptions<'_>,
        prior: Option<(&MountedBundle, BundleReconcile<'_>)>,
        image: CandidateImage,
    ) -> Box<MountedBundle> {
        let CandidateImage {
            effective_max_mount_nodes,
            rom,
            pools,
            virtual_sources,
            record_fields,
            bus,
            sandbox,
            root,
            end,
            schema_count,
        } = image;
        let previous = prior.map(|(mount, _)| mount);
        let dormant_children = prior.map_or_else(FxHashSet::default, |(mount, options)| {
            options.dormant_children.cloned().unwrap_or_else(|| {
                if options.mode.replaces_image() || options.reset {
                    FxHashSet::default()
                } else {
                    mount.bundle.dormant_children.clone()
                }
            })
        });
        let input_seats = prior.and_then(|(_, reconcile)| reconcile.input_seats);
        let input_tree = prior
            .and_then(|(_, reconcile)| reconcile.prior_tree)
            .unwrap_or(tree);
        let BundleMountOptions {
            parent: _,
            extern_paths: _,
            actions: _,
            tags,
            parameters,
            allow_incomplete_parameters,
            record_fields: _,
            package,
            schema_names,
            inherited_row_themes,
            row_context,
            host_schema_hash,
            environment,
            input_roles,
            presentation_seat,
            textures,
            icons,
            named_icons,
            cursors,
            materials: _,
            virtual_adapters,
            virtual_measured_capacity,
            max_mount_nodes,
            profile,
            sandbox: _,
            namespace,
            capture_properties,
        } = options;
        let root_style = row_context
            .map(|row| &row.style)
            .or_else(|| prior.and_then(|(_, r)| r.inherited_themes.map(|(_, style)| style)))
            .or_else(|| previous.map(MountedBundle::root_style))
            .map(|style| style.relocate(&pools))
            .unwrap_or_default();
        Box::new(MountedBundle {
            host: MountHostState {
                tree: tree.id(),
                store: store.id(),
                lifetime: previous
                    .map_or_else(|| Arc::new(()), |mount| mount.host.lifetime.clone()),
                source_mount: None,
                reload_impact: None,
                inputs: MountInputs {
                    capture_properties,
                    entry: EntryInputs {
                        namespace: previous
                            .map(|mount| mount.host.inputs.entry.namespace.clone())
                            .or_else(|| namespace.cloned())
                            .unwrap_or_else(|| {
                                MountId(smol_str::format_smolstr!("fret.bundle.{root:?}"))
                            }),
                        name: SmolStr::new(entry),
                        allow_incomplete_parameters,
                        parameters: parameters
                            .iter()
                            .map(|(name, value)| (SmolStr::new(name), value.clone()))
                            .collect(),
                        schema_names: schema_names.iter().map(SmolStr::new).collect(),
                        package_name: package.map(SmolStr::new),
                    },
                    profile,
                    host_schema_pin: previous
                        .and_then(|prior| prior.host.inputs.host_schema_pin)
                        .or(host_schema_hash),
                    input_roles: input_roles.to_vec(),
                    role_generations: input_seats.map_or_else(
                        || {
                            crate::collect_btree_map(input_roles.iter().map(|(name, seat)| {
                                (name.clone(), tree.input_seat_generation(*seat))
                            }))
                        },
                        |input| {
                            crate::collect_btree_map(
                                input
                                    .roles
                                    .iter()
                                    .map(|(name, _, generation)| (name.clone(), *generation)),
                            )
                        },
                    ),
                    presentation_seat,
                    presentation_seat_generation: input_seats.map_or_else(
                        || tree.input_seat_generation(presentation_seat),
                        |input| input.presentation.1,
                    ),
                    seat_generations: crate::collect_btree_map(
                        std::iter::once(presentation_seat)
                            .chain(input_roles.iter().map(|(_, seat)| *seat))
                            .map(|seat| (seat, input_tree.input_seat_generation(seat))),
                    ),
                    textures: crate::collect_btree_map(textures.iter().copied()),
                    icons: crate::collect_btree_map(
                        icons.iter().map(|(digest, icon)| (*digest, icon.clone())),
                    ),
                    named_icons: crate::collect_btree_map(
                        named_icons
                            .iter()
                            .map(|(name, icon)| (SmolStr::new(name), icon.clone())),
                    ),
                    cursors: crate::collect_btree_map(cursors.iter().copied()),
                    package: package
                        .map(|name| blake3_128_domain(DOMAIN_PKGID, name.as_bytes(), &[])),
                    virtual_measured_capacity,
                    max_mount_nodes,
                    effective_max_mount_nodes,
                },
                sandbox_gpu_lease: None,
                environment,
                host_environment: environment,
                mods: Vec::new(),
                mod_frame_usage: Vec::new(),
                mod_removals: None,
                staged_virtual: Default::default(),
                binding_mount: previous.and_then(|mount| mount.host.binding_mount),
                lower_faults: Default::default(),
                motion_faults: [0; 2],
                virtual_adapters: virtual_adapters.cloned().unwrap_or_default(),
            },
            bundle: Box::new(MountedImage {
                row_admission: None,
                prior_indices: None,
                program: self.clone(),
                rom,
                pools,
                root,
                bus,
                nodes: Slots::default(),
                lifecycle: Default::default(),
                instances: Slots::default(),
                port_schedule: ports::Schedule::default(),
                secret_targets: BTreeMap::new(),
                cold_secrets: BTreeMap::new(),
                structural_reads: BTreeSet::new(),
                structural_theme_schemas: [0; 4],
                structural_paths: BTreeSet::new(),
                has_structure: false,
                branches: Slots::default(),
                scopes: Slots::default(),
                boundaries: Default::default(),
                free: Default::default(),
                dormant_children,
                loop_reads: BTreeSet::new(),
                loop_revisions: BTreeMap::new(),
                loop_dags: Slots::default(),
                structure_environment: environment,
                structure_direction: tree.root_direction(),
                virtual_revisions: virtual_sources
                    .values()
                    .map(|source| {
                        let revision = virtual_adapters
                            .and_then(|adapters| adapters.get(&source.name))
                            .map(adapter_revision);
                        (source.name.clone(), revision)
                    })
                    .collect(),
                virtual_sources,
                virtual_windows: BTreeMap::new(),
                structural_virtual_rows: BTreeSet::new(),
                virtual_budgets: BTreeMap::new(),
                virtual_row_roots: BTreeMap::new(),
                virtual_spares: Default::default(),
                parked_frames: Default::default(),
                structure_generation: 0,
                root_style,
                inherited_row_themes: SmallVec::from_slice(inherited_row_themes),
                globals: FxHashMap::default(),
                record_fields,
                tags: MountedTags {
                    entries: tags.to_vec(),
                    #[cfg(test)]
                    slice_reads: Default::default(),
                },
                admitted_outputs: prior
                    .filter(|(mount, reconcile)| {
                        !reconcile.mode.replaces_image()
                            && self.same_image(&mount.bundle.program)
                            && std::ptr::eq(tags, mount.bundle.tags.entries.as_slice())
                    })
                    .map(|(mount, _)| Arc::clone(&mount.bundle.admitted_outputs))
                    .unwrap_or_default(),
                sandbox,
                sandbox_surface: None,
                sandbox_gpu: GpuAdmissionBudget::default(),
                sandbox_retained_gpu: GpuAdmissionBudget::default(),
                motion_generation: 0,
                choreography: Vec::new(),
                end,
                usage: StaticAdmissionSummary::default(),
                schema_count,
            }),
            scratch: MountScratch::default(),
        })
    }
}

impl MountedBundle {
    /// Returns the identity of the tree that owns the mount.
    pub fn tree_id(&self) -> TreeId {
        self.host.tree
    }

    pub(crate) fn store_id(&self) -> StoreId {
        self.host.store
    }
    pub(crate) fn lifetime_token(&self) -> std::sync::Weak<()> {
        Arc::downgrade(&self.host.lifetime)
    }
    pub(crate) fn captures_properties(&self) -> bool {
        self.host.inputs.capture_properties
    }
    pub(crate) fn children_dirty(&self) -> bool {
        self.scratch.children_dirty
    }
    pub(crate) fn mark_children_dirty(&mut self) {
        self.scratch.children_dirty = true;
    }
    pub(crate) fn source_mount(&self) -> Option<&crate::patch::SourceMount> {
        self.host.source_mount.as_deref()
    }
    pub(crate) fn source_mount_mut(&mut self) -> Option<&mut crate::patch::SourceMount> {
        self.host.source_mount.as_deref_mut()
    }
    pub(crate) fn attach_source(&mut self, source: Box<crate::patch::SourceMount>) {
        self.host.source_mount = Some(source);
    }
    /// The last successful reload's correspondence and session decisions.
    pub fn reload_impact(&self) -> Option<&crate::patch::PatchImpactReport> {
        self.host.reload_impact.as_deref()
    }
    pub(crate) fn record_reload_impact(&mut self, report: crate::patch::PatchImpactReport) {
        self.host.reload_impact = Some(Box::new(report));
    }
    /// Resolves an admitted host action by its public key.
    pub fn host_action(&self, name: &str) -> Option<fret_core::ActionId> {
        self.action(self.bundle.program.action_descriptor(name)?.action_id())
    }

    fn max_mount_nodes(&self) -> usize {
        self.host.inputs.effective_max_mount_nodes
    }

    pub(super) fn staging_node_limit(&self, deferred_admission: bool) -> usize {
        let admitted = self.max_mount_nodes();
        if !deferred_admission || admitted == 0 {
            return admitted;
        }
        // Deferred admission settles controller-owned dormancy (such as nested
        // `keep_lifecycle: .destroy` panels) before enforcing the final budget
        // in `admit_reconciliation`. Keep a bounded staging ceiling against DoS.
        let floor = if self.bundle.sandbox.is_some() {
            mount_node_limit(self.host.inputs.max_mount_nodes, None).min(MAX_SANDBOX_MOUNT_NODES)
        } else {
            DEFAULT_MAX_MOUNT_NODES
        };
        admitted.max(floor)
    }

    pub(super) fn check_mount_nodes(&self, attempted: usize) -> Result<(), BundleError> {
        self.check_mount_nodes_with_limit(attempted, self.max_mount_nodes())
    }

    pub(super) fn check_mount_nodes_with_limit(
        &self,
        attempted: usize,
        limit: usize,
    ) -> Result<(), BundleError> {
        if attempted > limit {
            // Keep policy violations visible to sandbox validation and rollback callers.
            self.check_sandbox_limit(SandboxLimit::Nodes, attempted)?;
        }
        MountLimitResource::Nodes.check(attempted, limit)
    }

    pub(super) fn check_mount_frames(&self, attempted: usize) -> Result<(), BundleError> {
        self.check_mount_frames_with_limit(attempted, self.max_mount_nodes())
    }

    pub(super) fn check_mount_frames_with_limit(
        &self,
        attempted: usize,
        limit: usize,
    ) -> Result<(), BundleError> {
        if attempted > limit {
            self.check_sandbox_limit(SandboxLimit::Nodes, attempted)?;
        }
        MountLimitResource::Frames.check(attempted, limit)
    }

    /// Returns the effective capability policy of this App mount.
    pub fn sandbox_policy(&self) -> Option<&SandboxPolicy> {
        self.sandbox().map(|sandbox| sandbox.policy.as_ref())
    }

    /// Returns the effective trust profile of this App mount.
    pub fn mount_profile(&self) -> crate::MountProfile {
        self.sandbox_policy()
            .map_or(crate::MountProfile::Trusted, |policy| {
                crate::MountProfile::sandboxed(policy.clone())
            })
    }

    pub(crate) fn sandbox(&self) -> Option<&Sandbox> {
        self.bundle.sandbox.as_ref()
    }

    pub(super) fn check_sandbox_limit(
        &self,
        limit: SandboxLimit,
        count: usize,
    ) -> Result<(), BundleError> {
        self.bundle.sandbox.as_ref().map_or(Ok(()), |sandbox| {
            sandbox
                .check_limit(limit, count)
                .map_err(BundleError::Sandbox)
        })
    }

    fn check_sandbox_expansion(&self) -> Result<(), BundleError> {
        let Some(sandbox) = &self.bundle.sandbox else {
            return Ok(());
        };
        self.check_sandbox_limit(SandboxLimit::Nodes, self.bundle.nodes.live_len())?;
        let mut subscribers = BTreeMap::<_, usize>::new();
        let mut depths = vec![0; self.bundle.nodes.len()];
        for (index, node) in self.bundle.nodes.indexed() {
            sandbox
                .check_bundle_tag(&self.bundle.tags, &node.tag)
                .map_err(BundleError::Sandbox)?;
            let depth = node
                .parent
                .and_then(|parent| depths.get(parent))
                .copied()
                .unwrap_or(0)
                + 1;
            self.check_sandbox_limit(SandboxLimit::Depth, depth)?;
            depths[index] = depth;
            if !node.visual_sources.is_empty() {
                let mut directives = BTreeSet::new();
                for prop in &node.props {
                    if self.bundle.program.string(prop.binding.name) != Some("@visual_from:")
                        || !directives.insert(prop.directive)
                    {
                        continue;
                    }
                    if let Some(super::bundle::Constant {
                        value: super::bundle::ConstantValue::Bits(target),
                        ..
                    }) = rom::literal(&self.bundle.program, prop.binding.dag)
                        && let Some(source) = self.scoped_handle(prop.instance, target)
                    {
                        let count = subscribers.entry(source).or_default();
                        *count += 1;
                        self.check_sandbox_limit(SandboxLimit::VisualSubscribers, *count)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn preflight_sandbox_gpu(&self) -> Result<GpuAdmissionBudget, BundleError> {
        let Some(sandbox) = &self.bundle.sandbox else {
            return Ok(GpuAdmissionBudget::default());
        };
        let mut skin = BundleEffects::default();
        for entry in self.bundle.rom.skins.values() {
            if let Some(owner) = self.bundle.rom.owners.get(&entry.owner) {
                for &binding in &owner.bindings {
                    skin.consider(&self.bundle.program, binding)?;
                }
            }
        }
        let animated_fade = self.bundle.rom.owners.values().any(|owner| {
            owner.frames.iter().any(|frame| {
                owner.children(frame.record).any(|(_, record)| {
                    record.tag == rom::PROPERTY
                        && self.bundle.program.string(record.symbol) == Some("opacity")
                })
            })
        });
        let mut budget = GpuAdmissionBudget::default();
        let mut branches = vec![false; self.bundle.nodes.len()];
        for node in self.bundle.nodes.iter() {
            if let Some(parent) = node.parent.and_then(|parent| branches.get_mut(parent)) {
                *parent = true;
            }
        }
        let mut drag = false;
        let mut blur = 0.0_f32;
        let mut unproved_shadow = false;
        let mut filter_attachments = 0_u64;
        for (index, node) in self.bundle.nodes.indexed() {
            let mut effects = BundleEffects::default();
            for prop in &node.props {
                effects.consider(&self.bundle.program, prop.binding)?;
            }
            for caller in self
                .bundle
                .lifecycle
                .structure
                .caller_styles
                .get(&index)
                .into_iter()
                .flatten()
            {
                let owner = self
                    .bundle
                    .instances
                    .get(caller.instance)
                    .and_then(|instance| self.bundle.rom.owners.get(&instance.owner))
                    .ok_or(INVALID)?;
                let end = owner.records.get(caller.record).ok_or(INVALID)?.end;
                let records = owner.records.get(caller.record..end).ok_or(INVALID)?;
                for binding in records.iter().flat_map(|record| owner.refs(record)) {
                    effects.consider(&self.bundle.program, binding)?;
                }
            }
            if matches!(
                node.tag.as_str(),
                "dialog" | "alert_dialog" | "sheet" | "drawer" | "command_palette"
            ) {
                effects.overlay = true;
            }
            if effects.skin {
                effects.combine(skin);
            }
            let faded = effects.fade || effects.motion && animated_fade;
            let branch = branches[index];
            let content = !matches!(node.defaults.kind, NodeKind::Box);
            let overlapping = branch
                || content && effects.paint
                || effects.blur > 0.0
                || effects.scrim_blur > 0.0;
            budget.isolated_layers += u64::from(effects.isolation || faded && overlapping);
            budget.clip_paths += u64::from(effects.polygon) + u64::from(effects.rounded);
            budget.backdrop_blurs += u64::from(effects.blur > 0.0)
                * (1 + u64::from(effects.overlay))
                + u64::from(effects.scrim_blur > 0.0);
            unproved_shadow |= effects.unproved_shadow;
            blur = blur
                .max(effects.blur)
                .max(effects.scrim_blur)
                .max(effects.spatial_blur);
            filter_attachments = filter_attachments.saturating_add(effects.spatial_filters);
            drag |= effects.drag;
        }
        budget.nesting_depth = budget.isolated_layers;
        let demand = sandbox
            .bound_bundle_gpu(budget, blur, filter_attachments, drag)
            .map_err(BundleError::Sandbox)?;
        if unproved_shadow {
            return Err(BundleError::Sandbox(bundle_gpu_bounds()));
        }
        Ok(demand)
    }

    pub(crate) fn sandbox_gpu_budget(&self) -> GpuAdmissionBudget {
        self.bundle
            .sandbox_gpu
            .combine(self.bundle.sandbox_retained_gpu, SourceSpan::default())
            .unwrap_or(GpuAdmissionBudget {
                isolated_layers: u64::MAX,
                nesting_depth: u64::MAX,
                backdrop_blurs: u64::MAX,
                blur_radius: u64::MAX,
                clip_paths: u64::MAX,
                offscreen_samples: u64::MAX,
            })
    }

    pub(super) fn prepare_sandbox_gpu(
        &mut self,
        previous: Option<&Self>,
        tree: &UiTree,
        store: &mut DataStore,
        surface: NodeId,
        retained: GpuAdmissionBudget,
    ) -> Result<(), BundleError> {
        let Some(sandbox) = &self.bundle.sandbox else {
            return Ok(());
        };
        self.bundle.sandbox_retained_gpu = retained;
        let span = SourceSpan::default();
        let total = self
            .bundle
            .sandbox_gpu
            .combine(self.bundle.sandbox_retained_gpu, span)
            .map_err(BundleError::Sandbox)?;
        total
            .check(sandbox.policy.limits.gpu, span)
            .map_err(BundleError::Sandbox)?;
        self.check_sandbox_surface(tree, Some(surface), self.host.environment)?;
        let token = if let Some(lease) =
            previous.and_then(|previous| previous.host.sandbox_gpu_lease.as_ref())
        {
            lease.token
        } else {
            let lease = MountRegistration::gpu(store, tree)?;
            let token = lease.token;
            self.host.sandbox_gpu_lease = Some(lease);
            token
        };
        store
            .admit_bundle_gpu(token, (tree.id(), tree.interaction_root(surface)), total)
            .map_err(BundleError::Sandbox)
    }

    pub(crate) fn admit_sandbox_surface(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        surface: NodeId,
        environment: Option<SurfaceEnvironment>,
    ) -> Result<(), BundleError> {
        self.check_sandbox_surface(tree, Some(surface), environment)?;
        if let Some(lease) = &self.host.sandbox_gpu_lease {
            store
                .admit_bundle_gpu(
                    lease.token,
                    (tree.id(), tree.interaction_root(surface)),
                    self.sandbox_gpu_budget(),
                )
                .map_err(BundleError::Sandbox)?;
        }
        Ok(())
    }

    pub(crate) fn sandbox_presentation_surface(&self, tree: &UiTree) -> NodeId {
        tree.interaction_root(self.bundle.sandbox_surface.unwrap_or(self.bundle.root))
    }

    pub(super) fn publish_sandbox_gpu(&mut self, store: &mut DataStore, surface: NodeId) {
        if let Some(lease) = &self.host.sandbox_gpu_lease {
            store.publish_gpu_reservation(lease.token, surface, self.sandbox_gpu_budget());
            store.retain_published_mount(lease.token);
        }
    }

    fn remove_sandbox_gpu_lease(&mut self, store: &mut DataStore) {
        if let Some(lease) = self.host.sandbox_gpu_lease.take() {
            store.remove_mount(lease.token);
        }
    }

    pub(in crate::runtime) fn check_sandbox_surface(
        &self,
        tree: &UiTree,
        surface: Option<NodeId>,
        environment: Option<SurfaceEnvironment>,
    ) -> Result<(), BundleError> {
        self.bundle.sandbox.as_ref().map_or(Ok(()), |sandbox| {
            sandbox
                .check_bundle_surface(self.sandbox_gpu_budget(), tree, surface, environment)
                .map_err(BundleError::Sandbox)
        })
    }

    pub(super) fn check_sandbox_scope_replacement(
        &self,
        tree: &UiTree,
        root: NodeId,
        openings: usize,
        releasing: impl Fn(NodeId) -> bool,
    ) -> Result<(), BundleError> {
        if let Some(sandbox) = &self.bundle.sandbox {
            let limits = sandbox.policy.limits;
            tree.check_mount_interaction_replacement(
                root,
                limits.max_overlays,
                limits.max_timers,
                openings,
                releasing,
            )
            .map_err(sandbox_interaction_error)?;
        }
        Ok(())
    }

    pub(super) fn install_sandbox_scope(&self, tree: &mut UiTree) -> Result<(), BundleError> {
        if let Some(sandbox) = &self.bundle.sandbox {
            let limits = sandbox.policy.limits;
            tree.set_mount_interaction_limits(
                self.bundle.root,
                Arc::downgrade(&self.host.lifetime),
                limits.max_overlays,
                limits.max_timers,
            )
            .map_err(sandbox_interaction_error)?;
        }
        Ok(())
    }

    /// Returns the row capacity and overscan for a one-dimensional virtual site.
    pub fn virtual_row_budget(&self, parent: NodeId, adapter: &str) -> Option<(usize, usize)> {
        let index = self.node_index(parent)?;
        let budget = self.bundle.virtual_budgets.get(&index)?.get(adapter)?;
        (budget.columns.is_none() && budget.frozen_rows == 0)
            .then_some((budget.rows.min(budget.cells), budget.overscan))
    }

    pub(crate) fn structural_paths(&self) -> impl Iterator<Item = PathId> + '_ {
        self.bundle.structural_paths.iter().copied()
    }

    /// Whether a retained binding or texture input subscribes to this store path.
    pub fn reads_path(&self, path: PathId) -> bool {
        self.bundle
            .lifecycle
            .resources
            .texture_inputs
            .as_ref()
            .is_some_and(|inputs| inputs.reads(path))
            || self
                .bundle
                .lifecycle
                .invalidation
                .as_ref()
                .is_some_and(|invalidation| invalidation.reads_path(path))
    }

    /// Generation of the retained bundle topology.
    #[doc(hidden)]
    pub fn structure_generation(&self) -> u64 {
        self.bundle.structure_generation
    }

    pub(crate) fn tracked_nodes(&self) -> impl Iterator<Item = (NodeId, bool)> + '_ {
        self.bundle
            .nodes
            .iter()
            .map(|node| (node.node, node.host_container))
    }

    /// Whether the node allows children supplied by the host.
    pub fn is_host_container(&self, id: NodeId) -> bool {
        self.live_node_index(id)
            .is_some_and(|index| self.bundle.nodes[index].host_container)
    }

    /// Returns the retained root of the component instance.
    pub fn root(&self) -> NodeId {
        self.bundle.root
    }

    /// Looks up a handle declared in the root component instance.
    pub fn named_node(&self, handle: &str) -> Option<NodeId> {
        self.bundle
            .instances
            .first()?
            .named_handle(handle)
            .filter(|&id| self.is_live_node(id))
    }

    /// Returns the authored seat role inherited by a retained node.
    pub fn input_role(&self, id: NodeId) -> Option<&str> {
        self.bundle.nodes[self.node_index(id)?]
            .input_role
            .as_deref()
    }

    /// Resolves the live seat for a retained node's authored input seat role.
    pub fn live_input_scope_seat(
        &self,
        tree: &UiTree,
        store: &DataStore,
        node: NodeId,
    ) -> Option<fret_core::SeatId> {
        self.check_owner(tree, store).ok()?;
        self.ensure_mounted(store).ok()?;
        if let Some(token) = self.host.binding_mount {
            tree.kind(node)?;
            return store.live_mount_input_role_seat(tree, token, self.input_seat_role(node)?);
        }
        self.input_scope_seat(tree, node)
    }

    /// Resolves a live node's role, falling back to the presentation seat for unannotated nodes.
    pub fn input_seat(
        &self,
        tree: &UiTree,
        store: &DataStore,
        node: NodeId,
    ) -> Option<fret_core::SeatId> {
        self.check_owner(tree, store).ok()?;
        self.ensure_mounted(store).ok()?;
        tree.kind(node)?;
        (node == self.bundle.root || self.is_live_node(node)).then_some(())?;
        let role = self.input_seat_role(node);
        if let Some(token) = self.host.binding_mount {
            return match role {
                Some(role) => store.mount_input_role_seat(token, role),
                None => Some(store.mount_presentation_seat(token)),
            };
        }
        match role {
            Some(role) => self
                .host
                .inputs
                .input_roles
                .iter()
                .find_map(|(name, seat)| (name == role).then_some(*seat)),
            None => Some(self.host.inputs.presentation_seat),
        }
    }

    /// Rebinds an existing input role and renews its seat generation.
    pub fn set_input_role(
        &mut self,
        tree: &UiTree,
        store: &mut DataStore,
        role: &str,
        seat: fret_core::SeatId,
    ) -> Result<(), BundleError> {
        self.check_owner(tree, store)?;
        self.ensure_mounted(store).map_err(BundleError::Sandbox)?;
        if let Some(token) = self.host.binding_mount {
            return store
                .set_mount_input_role(tree, token, role, seat)
                .then_some(())
                .ok_or(BundleError::UnknownInputSeatRole);
        }
        if !self
            .host
            .inputs
            .input_roles
            .iter()
            .any(|(name, _)| name == role)
        {
            return Err(BundleError::UnknownInputSeatRole);
        }
        self.rebind_seats(tree, Some(role), seat);
        Ok(())
    }

    /// Selects the seat whose device prompts are presented on unannotated nodes.
    pub fn set_presentation_seat(
        &mut self,
        tree: &UiTree,
        store: &mut DataStore,
        seat: fret_core::SeatId,
    ) -> Result<(), BundleError> {
        self.check_owner(tree, store)?;
        self.ensure_mounted(store).map_err(BundleError::Sandbox)?;
        if let Some(token) = self.host.binding_mount {
            store.register_mount_input(tree, token, self.presenting_surface(), seat, &[]);
            store.set_mount_input_seat(tree, token, seat);
        } else {
            self.rebind_seats(tree, None, seat);
        }
        Ok(())
    }

    fn rebind_seats(&mut self, tree: &UiTree, role: Option<&str>, seat: fret_core::SeatId) {
        let generation = tree.input_seat_generation(seat);
        let presentation = if role.is_none() {
            (seat, generation)
        } else {
            (
                self.host.inputs.presentation_seat,
                self.host.inputs.presentation_seat_generation,
            )
        };
        let roles = self
            .host
            .inputs
            .input_roles
            .iter()
            .map(|(name, old)| {
                if role == Some(name.as_str()) {
                    (name.clone(), seat, generation)
                } else {
                    (
                        name.clone(),
                        *old,
                        self.host
                            .inputs
                            .role_generations
                            .get(name)
                            .copied()
                            .unwrap_or_default(),
                    )
                }
            })
            .collect();
        self.update_input_seats(tree, presentation, roles);
    }

    /// Returns the last published seat for a node with an authored input role.
    pub fn input_scope_seat(&self, tree: &UiTree, id: NodeId) -> Option<fret_core::SeatId> {
        if self.host.tree != tree.id() {
            return None;
        }
        tree.kind(id)?;
        let index = self.live_node_index(id)?;
        let role = self.bundle.nodes[index].input_role.as_deref()?;
        let seat = self
            .host
            .inputs
            .input_roles
            .iter()
            .find_map(|(name, seat)| (name == role).then_some(*seat))?;
        let generation = self.host.inputs.role_generations.get(role).copied()?;
        (tree.input_seat_generation(seat) == generation).then_some(seat)
    }

    /// Returns the verified `AssetRef<Cursor>` BLAKE3-128 digest projected on a live visible node.
    pub fn node_cursor_asset(&self, id: NodeId) -> Option<[u8; 16]> {
        let index = self.live_node_index(id)?;
        if !self.bundle.nodes[index].visible {
            return None;
        }
        self.bundle.lifecycle.tables.node_cursors.get(&id).copied()
    }

    /// Looks up a visible host slot by its public key.
    pub fn host_slot(&self, key: &str) -> Option<NodeId> {
        self.matching_host_slots(key).next().map(|(_, node)| node)
    }

    /// Enumerates visible host slots with this key in mount order.
    pub fn host_slots(&self, key: &str) -> Vec<NodeId> {
        self.matching_host_slots(key)
            .map(|(_, node)| node)
            .collect()
    }

    /// Looks up a visible host slot within an authored owner's subtree.
    pub fn host_slot_in(&self, owner: NodeId, key: &str) -> Option<NodeId> {
        if owner == self.bundle.root {
            return self.host_slot(key);
        }
        let owner = self.live_node_index(owner)?;
        self.matching_host_slots(key).find_map(|(index, node)| {
            std::iter::successors(Some(index), |&index| self.bundle.nodes[index].parent)
                .any(|index| index == owner)
                .then_some(node)
        })
    }

    fn matching_host_slots<'a>(
        &'a self,
        key: &'a str,
    ) -> impl Iterator<Item = (usize, NodeId)> + 'a {
        let mut slots = self
            .bundle
            .nodes
            .indexed()
            .filter_map(move |(index, node)| {
                (node.visible
                    && node.host_slot.as_deref() == Some(key)
                    && self.is_live_node(node.node))
                .then_some((index, node.node))
            });
        let mut ordered = self.has_authored_reorder().then(|| {
            let mut slots: Vec<_> = slots.clone().collect();
            slots.sort_by_cached_key(|&(index, _)| self.authored_order_key(index));
            slots.into_iter()
        });
        std::iter::from_fn(move || match &mut ordered {
            Some(ordered) => ordered.next(),
            None => slots.next(),
        })
    }

    /// Returns the host data path bound to this ABI extern slot.
    pub fn extern_path(&self, id: u16) -> Option<PathId> {
        Some(self.bundle.bus.externs.get(&id)?.path)
    }

    /// Returns the host data path bound to the named extern, if admitted on this mount.
    pub fn extern_path_by_name(&self, name: &str) -> Option<PathId> {
        let hash = blake3_64(name.as_bytes());
        self.bundle
            .bus
            .externs
            .values()
            .find_map(|external| (external.descriptor.key_hash() == hash).then_some(external.path))
    }

    /// Returns the writeback path for a bound, public, writable extern.
    pub fn writeback_channel(&self, id: u16) -> Option<PathId> {
        let external = self.bundle.bus.externs.get(&id)?;
        (external.descriptor.flags() == 0).then_some(external.path)
    }

    /// Resolves an admitted host action ID from the binary action table.
    pub fn action(&self, id: u32) -> Option<ActionId> {
        self.bundle.bus.actions.get(&id).copied()
    }

    /// All ABI port descriptors for the selected component, including events and out ports.
    pub fn entry_ports(&self) -> &[EntryPortDesc] {
        &self.bundle.bus.ports
    }

    /// Controller protocol descriptors of the verified App.
    pub fn controller_wraps(&self) -> &[ControlWrapDesc] {
        &self.bundle.bus.controls
    }

    /// Reflected material parameter layouts of the verified App.
    pub fn material_layouts(&self) -> &[MaterialParamLayout] {
        &self.bundle.bus.materials
    }

    pub(crate) fn material_bindings(&self) -> impl Iterator<Item = &BundleMaterialBinding> {
        self.bundle.bus.material_bindings.values()
    }

    /// Returns the controller or primitive tag attached to a live authored node.
    pub fn tag(&self, node: NodeId) -> Option<&str> {
        self.live_tag(node)
    }

    /// Returns the unqualified `wraps` controller name attached to a component root node,
    /// even when the host has not registered a runtime behavior for that controller.
    pub fn wrapped_controller(&self, node: NodeId) -> Option<&str> {
        let symbol = self.bundle.nodes[self.live_node_index(node)?].wrapped_symbol?;
        let qualified = self.bundle.program.string(symbol)?;
        Some(
            qualified
                .rsplit_once("::")
                .map_or(qualified, |(_, name)| name),
        )
    }

    /// Returns the template owner ID and preorder ROM record of a live authored node.
    pub fn node_source_key(&self, node: NodeId) -> Option<(u16, u32)> {
        if node == self.bundle.root {
            return Some((self.bundle.instances.first()?.owner, 0));
        }
        let retained = &self.bundle.nodes[self.node_index(node)?];
        Some((
            self.bundle.instances.get(retained.instance)?.owner,
            retained.record,
        ))
    }

    /// Resolve a live node against the current source revision, when available.
    pub fn node_debug_origin(&self, node: NodeId) -> Option<crate::NodeDebugOrigin<'_>> {
        #[cfg(feature = "source")]
        {
            use fret_core::NodeSourceMap;
            let (owner, record) = self.node_source_key(node)?;
            self.bundle.program.node_sources()?.origin(owner, record)
        }
        #[cfg(not(feature = "source"))]
        {
            let _ = node;
            None
        }
    }

    #[cfg(feature = "source")]
    fn bind_source(&self, tree: &mut UiTree, id: NodeId, owner: u16, record: u32) {
        let Some(map) = self.bundle.program.node_sources() else {
            tree.clear_node_source(id);
            return;
        };
        tree.set_node_source(id, map.clone(), owner, record);
    }

    #[cfg(feature = "source")]
    fn refresh_node_sources(&self, tree: &mut UiTree) {
        if let Some((owner, record)) = self.entry_source_key() {
            self.bind_source(tree, self.bundle.root, owner, record);
        }
        for node in self.bundle.nodes.iter() {
            self.bind_source(
                tree,
                node.node,
                self.bundle.instances[node.instance].owner,
                node.record,
            );
        }
    }

    #[cfg(feature = "source")]
    pub(crate) fn entry_source_key(&self) -> Option<(u16, u32)> {
        Some((self.bundle.instances.first()?.owner, 0))
    }

    pub(crate) fn instance_id(
        &self,
        root: crate::InstanceId,
        node: NodeId,
    ) -> Option<crate::InstanceId> {
        let scope = if node == self.bundle.root {
            0
        } else {
            let node = &self.bundle.nodes[self.live_node_index(node)?];
            self.bundle.instances.get(node.instance)?.state_scope
        };
        self.scoped_instance_id(root, scope)
    }

    fn scoped_instance_id(
        &self,
        root: crate::InstanceId,
        scope: usize,
    ) -> Option<crate::InstanceId> {
        if scope == 0 {
            return Some(root);
        }
        let identity = self.bundle.instances.get(scope)?.identity.reload;
        let mut key = [0; 16];
        key[..8].copy_from_slice(&root.0.to_le_bytes());
        key[8..].copy_from_slice(&identity.to_le_bytes());
        let id = crate::InstanceId(blake3_64(&key));
        (id != root).then_some(id)
    }

    pub(crate) fn instance_state_path(
        &self,
        root: crate::InstanceId,
        id: crate::InstanceId,
        template: Option<&str>,
        name: &str,
    ) -> Option<PathId> {
        let mut matches = self
            .bundle
            .instances
            .indexed()
            .filter(|&(index, instance)| {
                index == instance.state_scope && self.scoped_instance_id(root, index) == Some(id)
            });
        let (scope, instance) = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        let owner = self.bundle.rom.owners.get(&instance.owner)?;
        if template.is_some_and(|name| self.bundle.program.string(owner.name) != Some(name)) {
            return None;
        }
        if let Some(slot) = self.public_state_slot(owner, name) {
            return self.diagnostic_target_path(WriteTarget::State {
                instance: scope,
                slot,
            });
        }
        let slot = build::parameters(&self.bundle.program, owner)
            .ok()?
            .into_iter()
            .find_map(|(slot, param, _, mode)| (mode != 0 && param == name).then_some(slot))?;
        self.diagnostic_target_path(WriteTarget::Backing {
            instance: scope,
            slot,
        })
    }

    pub(crate) fn refresh_source_metadata(&mut self, bundle: &FretBundle, tree: &mut UiTree) {
        #[cfg(feature = "source")]
        let changed = match (self.bundle.program.node_sources(), bundle.node_sources()) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        self.bundle.program.refresh_source_metadata(bundle);
        #[cfg(feature = "source")]
        if changed {
            self.refresh_node_sources(tree);
        }
        #[cfg(not(feature = "source"))]
        let _ = tree;
        self.refresh_event_source_metadata();
    }

    /// Resolves a uniquely named public module-level state or computed readback in the image.
    /// Use source-scoped lookup on `MountedBundle` to disambiguate names across modules.
    pub fn public_global_path(&self, name: &str) -> Option<PathId> {
        self.global_path(None, name, true)
    }

    pub(crate) fn global_path(
        &self,
        module: Option<&str>,
        name: &str,
        computed: bool,
    ) -> Option<PathId> {
        let mut slots = self
            .bundle
            .rom
            .globals
            .iter()
            .filter(|&&owner| {
                module.is_none_or(|module| self.bundle.program.declares_global(owner, module))
            })
            .filter_map(|id| {
                let owner = self.bundle.rom.owners.get(id)?;
                let declaration = owner.records.first()?;
                if declaration.tag != rom::STATE && !(computed && declaration.tag == rom::COMPUTED)
                {
                    return None;
                }
                owner
                    .refs(declaration)
                    .find(|binding| self.bundle.program.string(binding.name) == Some(name))?
                    .slot
            });
        let slot = slots.next()?;
        slots.next().is_none().then_some(())?;
        self.global_readback_path(slot)
    }

    fn public_state_slot(&self, owner: &rom::Owner, name: &str) -> Option<u16> {
        owner
            .records
            .iter()
            .filter(|record| record.tag == rom::STATE)
            .flat_map(|record| owner.refs(record))
            .find(|binding| self.bundle.program.string(binding.name) == Some(name))?
            .slot
    }

    /// Returns the authored part name of a mounted node.
    pub fn part(&self, node: NodeId) -> Option<&str> {
        let i = self.live_node_index(node)?;
        self.bundle
            .lifecycle
            .attachments
            .visual
            .get(&i)
            .unwrap_or(&self.bundle.nodes[i].part_name)
            .as_deref()
    }

    /// Returns the part role a `wraps headless::*` control root declares for itself.
    pub fn self_part(&self, node: NodeId) -> Option<&str> {
        self.live_self_part(node)
    }

    /// Resolves a projected node property to its admitted public host write channel.
    pub fn node_write_binding(&self, node: NodeId, property: &str) -> Option<WriteBinding> {
        let node = &self.bundle.nodes[self.node_index(node)?];
        let property = crate::schema::canonical_property(&node.tag, property);
        node.writebacks
            .iter()
            .find(|(name, _)| name == property)
            .and_then(|(_, channel)| self.resolve_channel(channel))
    }

    /// Borrows the latest value of a public `out` port after mount or frame evaluation.
    pub fn output(&self, port: u16) -> Option<&UiValue> {
        self.bundle
            .instances
            .first()?
            .values
            .get(self.bundle.bus.outputs.get(&port)?)
    }

    /// The next free coordinate for each of the twelve relocation pools.
    pub fn pool_watermark(&self) -> PoolRelocationBase {
        self.bundle.end
    }

    /// Returns the current relocation coordinates of an admitted Mod.
    pub fn mod_pool_base(&self, id: ModRuntimeId) -> Option<PoolRelocationBase> {
        self.host
            .mods
            .iter()
            .find(|layer| layer.id == id && layer.active)
            .map(|layer| layer.base)
    }

    /// Updates the host defaults used when the presenting surface supplies no environment.
    pub fn set_surface_environment(&mut self, environment: SurfaceEnvironment) {
        self.host.host_environment = Some(environment);
    }

    /// Returns the active viewport metrics (including root font size and accessibility text scale)
    /// for this mounted surface, falling back to `None` when no surface environment is bound.
    pub fn surface_viewport(
        &self,
        tree: &UiTree,
        store: &DataStore,
    ) -> Option<fret_core::layout::ViewportMetrics> {
        self.presentation_environment(tree, store, self.root())
            .or(self.host.environment)
            .map(|env| env.viewport)
    }

    pub(crate) fn presentation_environment(
        &self,
        tree: &UiTree,
        store: &DataStore,
        surface: NodeId,
    ) -> Option<SurfaceEnvironment> {
        store
            .surface_environment(tree.id(), surface)
            .or(self.host.host_environment)
    }

    fn apply_surface_environment(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        next: Option<crate::SurfaceEnvironment>,
    ) {
        let changed = match (self.host.environment, next) {
            (Some(old), Some(next)) => {
                old.color_scheme != next.color_scheme
                    || old.high_contrast != next.high_contrast
                    || old.reduced_motion != next.reduced_motion
            }
            (None, Some(next)) => {
                next.high_contrast
                    || next.reduced_motion == Some(true)
                    || next.color_scheme.is_some()
            }
            (Some(old), None) => {
                old.high_contrast || old.reduced_motion == Some(true) || old.color_scheme.is_some()
            }
            (None, None) => false,
        };
        if changed {
            tree.note_surface_appearance_changed(surface);
        }
        self.host.environment = next;
    }

    pub(crate) fn sync_surface_environment(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        surface: NodeId,
    ) {
        let next = self.presentation_environment(tree, store, surface);
        self.apply_surface_environment(tree, surface, next);
    }

    fn site_seat(&self, index: usize) -> fret_core::SeatId {
        self.bundle.nodes[index]
            .input_role
            .as_ref()
            .and_then(|role| {
                self.host
                    .inputs
                    .input_roles
                    .iter()
                    .find_map(|(name, seat)| (name == role).then_some(*seat))
            })
            .unwrap_or(self.host.inputs.presentation_seat)
    }

    fn same_input_seats(
        &self,
        presentation: (fret_core::SeatId, u64),
        roles: &[(SmolStr, fret_core::SeatId, u64)],
    ) -> bool {
        (
            self.host.inputs.presentation_seat,
            self.host.inputs.presentation_seat_generation,
        ) == presentation
            && self.host.inputs.input_roles.len() == roles.len()
            && self.host.inputs.input_roles.iter().zip(roles).all(
                |((role, seat), (name, next, generation))| {
                    role == name
                        && seat == next
                        && self.host.inputs.role_generations.get(role) == Some(generation)
                },
            )
    }

    pub(crate) fn update_input_seats(
        &mut self,
        tree: &UiTree,
        presentation: (fret_core::SeatId, u64),
        roles: SmallVec<[(SmolStr, fret_core::SeatId, u64); 4]>,
    ) {
        if self.same_input_seats(presentation, &roles) {
            return;
        }
        let next_roles = roles
            .iter()
            .map(|(name, seat, _)| (name.clone(), *seat))
            .collect();
        let bindings_changed = self.host.inputs.presentation_seat != presentation.0
            || self.host.inputs.input_roles != next_roles;
        self.host.inputs.presentation_seat = presentation.0;
        self.host.inputs.presentation_seat_generation = presentation.1;
        self.host.inputs.input_roles = next_roles;
        self.host.inputs.role_generations = crate::collect_btree_map(
            roles
                .into_iter()
                .map(|(name, _, generation)| (name, generation)),
        );
        if bindings_changed {
            self.refresh_event_input_seats();
        }
        self.host.inputs.seat_generations = crate::collect_btree_map(
            std::iter::once(self.host.inputs.presentation_seat)
                .chain(self.host.inputs.input_roles.iter().map(|(_, seat)| *seat))
                .map(|seat| (seat, tree.input_seat_generation(seat))),
        );
        self.bundle.lifecycle.tables.focus_observations.clear();
        if let Some(mut invalidation) = self.bundle.lifecycle.invalidation.take() {
            invalidation.input_seats_changed(self, tree);
            self.bundle.lifecycle.invalidation = Some(invalidation);
        }
    }

    /// Prepares the frame (`UiTree::begin_frame`), samples externally recorded Mod quotas, and
    /// updates retained bindings.
    ///
    /// Callers should not invoke `UiTree::begin_frame` separately before `flush` in the same frame,
    /// as doing so clears Mod quota diagnostics before `flush` runs.
    pub fn flush(&mut self, tree: &mut UiTree, store: &mut DataStore) -> Result<(), BundleError> {
        self.discard_staged_text_hashes();
        if self.host.source_mount.is_some() {
            return self
                .flush_retained(tree, store, None)
                .map(|_| ())
                .map_err(BundleError::Sandbox);
        }
        self.check_owner(tree, store)?;
        store.sync_fallback();
        let surface = self.sandbox_presentation_surface(tree);
        let environment = self.presentation_environment(tree, store, surface);
        let prepared = self.prepare_bundle_structure(
            tree,
            store,
            self.host
                .staged_virtual
                .dirty
                .then(|| self.requested_adapters()),
            environment,
            BundleReconcile::default(),
        )?;
        if prepared.is_none() {
            self.admit_sandbox_surface(tree, store, surface, environment)?;
        }
        tree.begin_style_reconciliation();
        self.apply_surface_environment(tree, surface, environment);
        if !tree.is_applying_layout_feedback() {
            let before = tree.frame_generation();
            tree.begin_mount_frame(None);
            if tree.frame_generation() != before {
                self.reset_virtual_feedback_budget();
            }
        }
        let flush = self.publish_update(tree, store, prepared);
        tree.end_style_reconciliation();
        flush?;
        self.publish_sandbox_surface(store, tree, surface);
        self.scratch.presence_changes.clear();
        Ok(())
    }

    /// Admits controller-owned child subtrees before publishing refreshed bindings.
    #[doc(hidden)]
    pub fn flush_with_controllers(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        force: bool,
        retained_output: &reload::RetainedOutput<'_>,
        mut prepare: impl FnMut(
            &mut DataStore,
            crate::patch::ControllerCandidate<'_>,
            &mut crate::patch::ControllerProjections<'_>,
        ),
    ) -> Result<SmallVec<[NodeId; 4]>, BundleError> {
        self.flush_with_controller_view(
            tree,
            store,
            force,
            retained_output,
            |_, store, candidate, edits| {
                prepare(store, candidate, edits);
            },
        )
    }

    #[doc(hidden)]
    pub fn flush_with_controller_view(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        force: bool,
        retained_output: &reload::RetainedOutput<'_>,
        prepare: impl FnMut(
            &UiTree,
            &mut DataStore,
            crate::patch::ControllerCandidate<'_>,
            &mut crate::patch::ControllerProjections<'_>,
        ),
    ) -> Result<SmallVec<[NodeId; 4]>, BundleError> {
        self.flush_with_controller_admission(tree, store, force, retained_output, prepare, |_| {
            Ok(())
        })
    }

    /// Checks the settled controller topology before committing a structural refresh.
    #[doc(hidden)]
    pub fn flush_with_controller_admission(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        force: bool,
        retained_output: &reload::RetainedOutput<'_>,
        mut prepare: impl FnMut(
            &UiTree,
            &mut DataStore,
            crate::patch::ControllerCandidate<'_>,
            &mut crate::patch::ControllerProjections<'_>,
        ),
        mut validate: impl FnMut(&MountedBundle) -> Result<(), BundleError>,
    ) -> Result<SmallVec<[NodeId; 4]>, BundleError> {
        self.check_owner(tree, store)?;
        store.sync_fallback();
        let surface = self.sandbox_presentation_surface(tree);
        let environment = self.presentation_environment(tree, store, surface);
        let mut dormant = None;
        let mut outputs = ControllerOutputs::default();
        for _ in 0..96 {
            let prepared = self.prepare_structure(
                tree,
                store,
                self.host
                    .staged_virtual
                    .dirty
                    .then(|| self.requested_adapters()),
                environment,
                BundleReconcile {
                    force: force
                        || self.scratch.children_dirty
                        || dormant.is_some()
                        || !outputs.is_empty(),
                    dormant_children: dormant.as_ref(),
                    retained_output: Some(retained_output),
                    controller_outputs: Some(&outputs),
                    admission: ReconcileAdmission::Deferred,
                    ..Default::default()
                },
            )?;
            let prepared = if let Some(mut prepared) = prepared {
                let (next, next_outputs) = prepared.prepare_controllers(
                    self,
                    self.module().map(Arc::as_ref),
                    store,
                    &outputs,
                    |store, candidate, edits| prepare(tree, store, candidate, edits),
                );
                if next.is_some() || next_outputs.is_some() {
                    dormant = next.or(dormant);
                    if let Some(samples) = next_outputs {
                        outputs = samples;
                    }
                    continue;
                }
                if let Some(view) = prepared.controller_view(self) {
                    validate(view.mount())?;
                }
                self.admit_mount_reconciliation(
                    tree,
                    store,
                    &mut prepared,
                    ReconcileAdmission::Standalone,
                )?;
                Some(PreparedBundleUpdate::Structure(prepared))
            } else {
                self.admit_sandbox_surface(tree, store, surface, environment)?;
                None
            };
            tree.begin_style_reconciliation();
            self.apply_surface_environment(tree, surface, environment);
            self.reset_virtual_feedback_budget();
            tree.begin_mount_frame(None);
            let flush = self.publish_update(tree, store, prepared);
            tree.end_style_reconciliation();
            flush?;
            self.publish_sandbox_surface(store, tree, surface);
            return Ok(self.take_presence_changes());
        }
        Err(mount_error("E205", "controller panel mounts do not settle"))
    }

    /// Authored nodes visited by the most recent binding publication.
    pub fn last_flush_node_count(&self) -> usize {
        self.scratch.last_flush_nodes
    }

    pub(crate) fn clear_consumed_bundle_changes(&self, store: &DataStore) {
        if let Some(dirty) = &self.bundle.lifecycle.invalidation {
            dirty.clear_consumed_bundle_changes(store);
        }
    }

    pub(crate) fn publish_sandbox_surface(
        &mut self,
        store: &mut DataStore,
        tree: &UiTree,
        surface: NodeId,
    ) {
        if self.bundle.sandbox.is_none() {
            return;
        }
        if self.scratch.row_exits.is_empty()
            && self.scratch.exit_removals.is_empty()
            && self.bundle.lifecycle.tables.frozen_bindings.is_empty()
            && !self.has_portal_exit(tree)
        {
            self.bundle.sandbox_retained_gpu = GpuAdmissionBudget::default();
        }
        self.publish_sandbox_gpu(store, tree.interaction_root(surface));
    }

    fn begin_flush(&mut self, tree: &mut UiTree, store: &mut DataStore) -> Result<(), BundleError> {
        self.release_preview_paint(tree);
        store.sync_material_paint(tree);
        let mut rolled_back = 0;
        for layer in &mut self.host.mods {
            if layer.active && tree.mod_runtime_state(layer.id) == Some(ModRuntimeState::RolledBack)
            {
                layer.active = false;
                rolled_back += 1;
            }
        }
        if rolled_back != 0 {
            self.compact_mods(rolled_back)?;
        }
        if self.scratch.token_readbacks.dirty
            && let Some(owner) = self.publication_owner()
        {
            self.refresh_token_readbacks(store, owner);
        }
        Ok(())
    }

    fn flush_admitted(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), BundleError> {
        self.begin_flush(tree, store)?;
        self.reap_row_exits(tree, store);
        self.flush_projection(tree, store)
    }

    pub(crate) fn flush_projection(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), BundleError> {
        self.reap_exit_removals(tree, store);
        self.refresh_virtual_geometry(tree, store)?;
        self.refresh_dirty(tree, store)?;
        self.refresh_dirty_effects(tree, store)?;
        self.settle_modal_barriers(tree);
        self.reap_exit_removals(tree, store);
        self.publish_scroll_progress(tree, store)?;
        self.refresh_event_environment();
        self.publish_motion_faults(store);
        Ok(())
    }

    fn refresh_dirty_effects(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), BundleError> {
        if let Some(mut dirty) = self.bundle.lifecycle.invalidation.take() {
            let result = dirty.project_effects(self, tree, store);
            self.bundle.lifecycle.invalidation = Some(dirty);
            result
        } else {
            self.refresh_portals(tree, store)?;
            self.observe_focus_requests(tree, store);
            Ok(())
        }
    }

    pub(crate) fn has_resumed_exit_bindings(&self, tree: &UiTree) -> bool {
        self.bundle
            .lifecycle
            .tables
            .frozen_bindings
            .iter()
            .any(|&node| !tree.is_exiting_snapshot(node))
            || self
                .scratch
                .exit_removals
                .iter()
                .any(|&node| !tree.is_exiting_snapshot(node))
    }

    pub(crate) fn has_pending_selector_changes(&self, tree: &UiTree) -> bool {
        tree.has_pending_selector_changes(|node| self.node_index(*node).is_some())
    }

    fn publish_staged_adapters(&mut self) -> Result<(), BundleError> {
        let staged = self
            .host
            .staged_virtual
            .adapters
            .as_deref_mut()
            .ok_or(rom::INVALID)?;
        std::mem::swap(&mut self.host.virtual_adapters, staged);
        self.host.staged_virtual.dirty = false;
        Ok(())
    }

    pub(crate) fn has_staged_adapters(&self) -> bool {
        self.host.staged_virtual.dirty
    }

    /// Stages an adapter revision for the next reconcile.
    pub fn stage_virtual_adapter(
        &mut self,
        id: impl Into<SmolStr>,
        snapshot: impl Into<VirtualAdapterSnapshot>,
    ) -> std::result::Result<(), crate::patch::VirtualAdapterError> {
        self.stage_adapters().insert(id, snapshot)?;
        self.host.staged_virtual.dirty = true;
        Ok(())
    }

    /// Stages detachment. An active site must select another owner before this can publish.
    pub fn remove_virtual_adapter(&mut self, id: &str) -> bool {
        let changed = self.stage_adapters().remove(id);
        self.host.staged_virtual.dirty |= changed;
        changed
    }

    fn stage_adapters(&mut self) -> &mut VirtualAdapters {
        let staged = self
            .host
            .staged_virtual
            .adapters
            .get_or_insert_with(Default::default);
        if !self.host.staged_virtual.dirty {
            staged.copy_from(&self.host.virtual_adapters);
        }
        staged
    }
    pub(crate) fn requested_adapters(&self) -> &VirtualAdapters {
        self.host
            .staged_virtual
            .adapters
            .as_deref()
            .filter(|_| self.host.staged_virtual.dirty)
            .unwrap_or(&self.host.virtual_adapters)
    }
    pub(crate) fn requested_adapters_mut(&mut self) -> &mut VirtualAdapters {
        self.host
            .staged_virtual
            .adapters
            .as_deref_mut()
            .filter(|_| self.host.staged_virtual.dirty)
            .unwrap_or(&mut self.host.virtual_adapters)
    }
    /// Whether a live property has an authored declaration or projected value.
    pub fn has_authored_prop(&self, store: &DataStore, node: NodeId, name: &str) -> bool {
        self.has_active_property(node, name) || self.active_property(store, node, name).is_some()
    }
    pub(crate) fn binding_owner(&self) -> Option<MountToken> {
        self.host.binding_mount.or_else(|| {
            self.bundle
                .lifecycle
                .events
                .event_scope
                .as_ref()
                .map(events::Scope::token)
        })
    }

    /// Overrides visibility-based binding delivery for a live bundle subtree.
    pub fn set_subtree_bindings(
        &self,
        store: &mut DataStore,
        node: NodeId,
        policy: crate::patch::SubtreeBindings,
    ) -> bool {
        self.host.store == store.id()
            && self.is_live_node(node)
            && self.binding_owner().is_some_and(|owner| {
                store
                    .mount_changes_mut(owner)
                    .is_some_and(|changes| changes.set_subtree_bindings(node, policy))
            })
    }

    /// Projects bindings resumed by a controller after its panel became active.
    pub fn publish_resumed_bindings(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<bool, BundleError> {
        self.check_owner(tree, store)?;
        if !self.needs_resumption(tree, store) {
            return Ok(false);
        }
        self.flush_projection(tree, store)?;
        self.finish_control_update(store);
        Ok(true)
    }

    /// Publishes the bindings exposed by an admitted controller change. Geometry,
    /// portal routing and motion admission run in the next mount publication.
    #[doc(hidden)]
    pub fn commit_resumed_bindings(&mut self, tree: &mut UiTree, store: &mut DataStore) -> bool {
        if self.check_owner(tree, store).is_err() || !self.needs_resumption(tree, store) {
            return false;
        }
        if self.refresh_resumed_nodes(tree, store).is_err() {
            return false;
        }
        self.refresh_event_environment();
        self.publish_motion_faults(store);
        self.finish_control_update(store);
        true
    }

    pub(crate) fn needs_resumption(&self, tree: &UiTree, store: &DataStore) -> bool {
        self.has_resumed_exit_bindings(tree)
            || self.has_pending_selector_changes(tree)
            || self
                .binding_owner()
                .and_then(|owner| store.mount_changes(owner))
                .is_some_and(|changes| !changes.resumed_bindings.is_empty())
    }

    fn publish_motion_faults(&mut self, store: &mut DataStore) {
        let [range, divisor] = std::mem::take(&mut self.host.motion_faults);
        if range != 0 {
            store.record_animation_delay_faults(range as u64);
        }
        for _ in 0..divisor {
            store.record_presentation_fault(crate::expr::EvalFault::ZeroDivisor);
        }
    }

    /// Admits a verified archive, preserving the App and earlier layers on failure.
    pub fn mount_mod(
        &mut self,
        archive: &ModArchive,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<ModMount, BundleError> {
        self.check_owner(tree, store)?;
        if self.bundle.sandbox.is_some() {
            return Err(BundleError::Sandbox(issue(
                ValidationKind::GpuBoundsUnproved,
                SourceSpan::default(),
                "a Mod cannot replace restricted App paint without a combined admission proof",
            )));
        }
        let bundle = archive.bundle();
        if bundle.header().role != BundleRole::Mod
            || self.host.inputs.package != Some(bundle.header().binding_hash)
        {
            return Err(LoadError::BindingOrVersionMismatch.into());
        }
        archive.enforce_profile(&self.host.inputs.profile)?;
        let declared = bundle.admission();
        check_mod_admission_and_semver(
            self.bundle.program.admission().pkg_semver,
            &self.bundle.usage,
            &declared,
            &StaticAdmissionSummary::default(),
            &self.host.inputs.profile,
        )?;
        let rom = Templates::read(bundle)?;
        let mut pools = Pools::read(
            bundle,
            &rom,
            &[],
            self.host.inputs.profile.allow_mod_hdr_headroom,
        )?;
        let imports = pools.relocate_imports(&self.bundle.pools, bundle)?;
        let mut mod_to_host_types = BTreeMap::new();
        let table_imports =
            pools.table_imports(&self.bundle.bus, store, bundle, &mut mod_to_host_types)?;
        let mut overrides = rom::overrides(bundle, &rom)?;
        let mut stale_parts = 0;
        for entry in &overrides {
            pools.index_contrast_body(&entry.owner, 0);
            if let Some(&caps) = self.bundle.rom.caps.get(&entry.part) {
                if entry.caps & !caps != 0 {
                    return Err(mount_error(
                        "W602",
                        "host revoked required part capabilities",
                    ));
                }
            } else {
                stale_parts += 1;
            }
            style::validate_override(bundle, entry, &self.host.inputs.profile)?;
            motion::validate_mod(bundle, &rom, entry)?;
        }
        pools.verify_bindings(
            rom.owners
                .values()
                .chain(overrides.iter().map(|part| &part.owner))
                .flat_map(|owner| &owner.bindings),
            self.bundle.end,
            &imports,
        )?;
        let (derived, dynamic) =
            pools::derive_mod_minimum(bundle, &rom, &overrides, &self.host.inputs.profile)?;
        if stale_parts != 0 {
            overrides.retain(|entry| self.bundle.rom.caps.contains_key(&entry.part));
        }
        if overrides.is_empty() && pools.themes.is_empty() {
            return Ok(ModMount {
                id: None,
                stale_parts,
            });
        }
        let usage = check_mod_admission_and_semver(
            self.bundle.program.admission().pkg_semver,
            &self.bundle.usage,
            &declared,
            &derived,
            &self.host.inputs.profile,
        )?;
        let schema_count = self
            .bundle
            .schema_count
            .checked_add(pools.schema_count)
            .filter(|&n| n <= 254)
            .ok_or(QUOTA)?;
        let end = self.bundle.end.checked_advance(pools.counts)?;
        // The candidate's ROM views are private until this point. Publishing a single
        // layer and its watermark commits all pool coordinates together.
        let id = tree.register_mod_runtime(ModFrameUsage::default().with(|options| {
            options.resources = mod_usage(declared);
            options.blur_radius_dp = declared.max_blur_radius_dp;
        }));
        self.host.mods.push(ModLayer {
            id,
            archive: archive.clone(),
            bundle: bundle.clone(),
            rom,
            counts: pools.counts,
            pools,
            table_imports,
            mod_to_host_types,
            imports,
            overrides,
            summary: declared,
            base: self.bundle.end,
            previous_usage: self.bundle.usage,
            previous_schema_count: self.bundle.schema_count,
            dynamic,
            node_usage: FxHashMap::default(),
            usage: None,
            active: true,
        });
        self.host.mod_frame_usage.push(ModFrameUsage::default());
        self.bundle.end = end;
        self.bundle.schema_count = schema_count;
        self.bundle.usage = usage;
        self.bundle.motion_generation = self.bundle.motion_generation.wrapping_add(1);
        if let Some(invalidation) = &mut self.bundle.lifecycle.invalidation {
            invalidation.mods_changed(&self.host.mods);
        }
        if let Some(owner) = self.publication_owner() {
            self.refresh_token_readbacks(store, owner);
        }
        Ok(ModMount {
            id: Some(id),
            stale_parts,
        })
    }

    /// Removes an active overlay. Resting App styles and prior overlays are resolved on flush.
    pub fn unmount_mod(
        &mut self,
        id: ModRuntimeId,
        tree: &mut UiTree,
    ) -> Result<bool, BundleError> {
        if self.host.tree != tree.id() {
            return Err(owner_error());
        }
        let Some(layer) = self
            .host
            .mods
            .iter_mut()
            .find(|layer| layer.id == id && layer.active)
        else {
            return Ok(false);
        };
        layer.active = false;
        tree.rollback_mod_runtime(id);
        self.compact_mods(1)?;
        Ok(true)
    }

    /// Removes this mount and returns its final changes. A mismatched owner leaves it intact.
    pub fn unmount(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> crate::patch::MountDelta {
        self.unmount_with_delta(tree, store).unwrap_or_default()
    }

    /// Retires the subtree and drains the final changes for its controllers.
    pub fn unmount_with_delta(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<crate::patch::MountDelta, BundleError> {
        if !self.retire(tree, store)? {
            return Ok(Default::default());
        }
        Ok(self.take_control_delta())
    }

    /// Releases this mount after its root was removed by the host or an enclosing mount.
    /// Returns whether this call retired the mount. The final controller delta remains available.
    pub fn retire_if_root_lost(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<bool, BundleError> {
        self.check_owner_identity(tree, store)?;
        if self.bundle.root == NodeId::default() || self.ensure_root(tree).is_ok() {
            return Ok(false);
        }
        self.retire(tree, store)
    }

    pub(crate) fn retire(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<bool, BundleError> {
        self.check_owner_identity(tree, store)?;
        if self.bundle.root == NodeId::default() {
            return Ok(false);
        }
        let registration = self.registered_source();
        let tracked = self.tracks_changes(store);
        // An enclosing mount may have retired this registration without its handle.
        // Its store delta owns the final live set, while earlier removals stay local.
        let detached = registration.filter(|&(token, _)| store.mount_changes(token).is_none());
        let prior = detached.map(|_| self.take_pending_removals());
        if let Some((token, _)) = registration {
            store.preserve_unmount_edits(tree, token);
            self.coalesce_unmount();
        }
        self.forget_choreography(store);
        self.remove_sandbox_gpu_lease(store);
        self.release_preview_paint(tree);
        self.retire_mount_nodes(tree, store);
        self.scratch.property_scratch = Vec::new();
        self.scratch.keyed = Default::default();
        self.scratch.window = Default::default();
        self.scratch.scoped_tree = None;
        self.scratch.staged_text_hashes = SmallVec::new();
        for layer in self.host.mods.drain(..) {
            tree.rollback_mod_runtime(layer.id);
        }
        let root = std::mem::take(&mut self.bundle.root);
        let _ = tree.remove_subtree(root);
        if let Some((token, surface)) = registration {
            store.remove_mount(token);
            if let Some(prior) = prior {
                self.restore_retired_removals(prior, store.take_retired_delta(token));
            } else if !tracked {
                self.discard_control_changes();
            }
            if root == surface {
                store.remove_surface_environment(self.host.tree, root);
            }
        }
        self.bundle.nodes.clear();
        self.bundle.instances.clear();
        self.bundle.bus = HostBus::default();
        self.scratch.presence_changes.clear();
        self.scratch.row_exits.clear();
        self.scratch.exit_removals.clear();
        Ok(true)
    }

    pub(crate) fn check_owner(&self, tree: &UiTree, store: &DataStore) -> Result<(), BundleError> {
        self.check_owner_identity(tree, store)?;
        tree.kind(self.bundle.root)
            .is_some()
            .then_some(())
            .ok_or_else(owner_error)
    }

    #[doc(hidden)]
    pub fn check_owner_identity(
        &self,
        tree: &UiTree,
        store: &DataStore,
    ) -> Result<(), BundleError> {
        (self.host.tree == tree.id() && self.host.store == store.id())
            .then_some(())
            .ok_or_else(owner_error)
    }

    fn compact_mods(&mut self, mut removed: usize) -> Result<(), BundleError> {
        {
            self.scratch.token_readbacks.dirty = true;
        }
        self.bundle.motion_generation = self.bundle.motion_generation.wrapping_add(1);
        if let Some(invalidation) = &mut self.bundle.lifecycle.invalidation {
            invalidation.mods_changed(&self.host.mods);
        }
        while self.host.mods.last().is_some_and(|layer| !layer.active) {
            let layer = self.host.mods.pop().ok_or(INVALID)?;
            self.bundle.end = layer.base;
            self.bundle.schema_count = layer.previous_schema_count;
            self.bundle.usage = layer.previous_usage;
            self.host.mod_frame_usage.pop();
            removed -= 1;
        }
        if removed == 0 {
            return Ok(());
        }
        self.host.mods.retain(|layer| layer.active);
        self.host.mod_frame_usage.truncate(self.host.mods.len());
        self.bundle.end = self.bundle.pools.counts;
        self.bundle.schema_count = self.bundle.pools.schema_count;
        self.bundle.usage = StaticAdmissionSummary::default();
        for layer in &mut self.host.mods {
            layer.base = self.bundle.end;
            layer.previous_usage = self.bundle.usage;
            layer.previous_schema_count = self.bundle.schema_count;
            self.bundle.end = self.bundle.end.checked_advance(layer.counts)?;
            self.bundle.schema_count += layer.pools.schema_count;
            self.bundle.usage = check_mod_admission_and_semver(
                self.bundle.program.admission().pkg_semver,
                &self.bundle.usage,
                &layer.summary,
                &StaticAdmissionSummary::default(),
                &self.host.inputs.profile,
            )?;
        }
        Ok(())
    }
}

fn adapter_revision(snapshot: &VirtualAdapterSnapshot) -> VirtualRevision {
    VirtualRevision {
        generation: snapshot.generation(),
        revision: snapshot.revision(),
    }
}

pub(crate) fn sandbox_interaction_error(error: fret_core::TreeError) -> BundleError {
    match error {
        fret_core::TreeError::MountOverlayLimit(max) => {
            BundleError::Sandbox(SandboxLimit::Overlays.issue(max, SourceSpan::default()))
        }
        fret_core::TreeError::MountTimerLimit(max) => {
            BundleError::Sandbox(SandboxLimit::Timers.issue(max, SourceSpan::default()))
        }
        _ => tree_error(error),
    }
}

fn mod_usage(declared: StaticAdmissionSummary) -> ModRuntimeUsage {
    ModRuntimeUsage::default().with(|options| {
        options.offscreen_layers = u32::from(declared.offscreen_layers);
        options.dynamic_ink_slots = u32::from(declared.dynamic_ink_slots);
        options.dynamic_gradient_slots = u32::from(declared.dynamic_gradient_slots);
        options.dynamic_clamp_calc_slots = u32::from(declared.dynamic_clamp_calc_slots);
        options.total_anim_tracks = u32::from(declared.concurrent_anim_tracks);
        options.font_atlas_bytes = u64::from(declared.font_atlas_bytes);
        options.texture_atlas_bytes = u64::from(declared.texture_atlas_bytes);
    })
}

fn mount_error(code: &'static str, message: &'static str) -> BundleError {
    BundleError::Mount { code, message }
}
fn owner_error() -> BundleError {
    mount_error("E609", "mount belongs to a different tree or store")
}
fn tree_error(error: fret_core::TreeError) -> BundleError {
    let message = match error {
        fret_core::TreeError::ModOwnershipConflict => "cannot reparent across Mod ownership",
        fret_core::TreeError::InvalidContainerQuery => "invalid container query registration",
        _ => "retained tree rejected the operation",
    };
    mount_error("E310", message)
}
