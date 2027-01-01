use std::collections::{BTreeMap, BTreeSet};

use fret_core::{NodeId, UiTree};
use fret_data::{
    DataStore,
    patch::{CompiledModule, GpuAdmissionBudget},
    runtime::FretBundle,
    runtime::MountedBundle,
};
use serde::Serialize;

use super::{PatchError, PatchPlan, PatchSnapshot, load_candidate};

pub use fret_data::patch::{
    ReloadDecision, ReloadEvidence, ReloadResetReason, ReloadResources, ReloadSurvivor,
};

/// Pair of observations across a preview reload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Change<T> {
    before: T,
    after: T,
}

impl<T> Change<T> {
    /// Pairs the baseline and candidate observations.
    pub fn new(before: T, after: T) -> Self {
        Self { before, after }
    }

    /// Value in the mounted baseline.
    pub fn before(&self) -> &T {
        &self.before
    }

    /// Value after applying the candidate.
    pub fn after(&self) -> &T {
        &self.after
    }

    /// Returns `(before, after)` without cloning.
    pub fn into_parts(self) -> (T, T) {
        (self.before, self.after)
    }
}

/// Change to one resolved property on a preview node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PresentationChange {
    node: NodeId,
    property: String,
    change: Change<Option<PresentationProperty>>,
}

impl PresentationChange {
    /// Node whose style trace changed.
    pub fn node(&self) -> NodeId {
        self.node
    }

    /// Name of the affected style property.
    pub fn property(&self) -> &str {
        &self.property
    }

    /// Resolved values on both sides, absent where the property is unset.
    pub fn change(&self) -> &Change<Option<PresentationProperty>> {
        &self.change
    }
}

/// Resolved style evidence for one preview property.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PresentationProperty {
    origin: &'static str,
    value_digest: String,
    dependencies: Vec<String>,
}

impl PresentationProperty {
    /// Source of the winning style value.
    pub fn origin(&self) -> &'static str {
        self.origin
    }

    /// SHA-256 of the formatted resolved value.
    pub fn value_digest(&self) -> &str {
        &self.value_digest
    }

    /// Dependency paths remaining after redaction.
    pub fn dependencies(&self) -> &[String] {
        &self.dependencies
    }
}

/// Difference in the generated bindings for one symbol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AbiChange {
    symbol: String,
    change: Change<Option<String>>,
}

impl AbiChange {
    /// Binding symbol affected by reload.
    pub fn symbol(&self) -> &str {
        &self.symbol
    }

    /// Old and new ABI entries, absent for additions or removals.
    pub fn change(&self) -> &Change<Option<String>> {
        &self.change
    }
}

/// Change in effective diagnostic redaction for a data path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PrivacyChange {
    path: String,
    change: Change<Option<bool>>,
}

impl PrivacyChange {
    /// Name of the inspected data path.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Redaction state on each side where the path exists.
    pub fn change(&self) -> &Change<Option<bool>> {
        &self.change
    }
}

/// Observed effects of applying a draft to an isolated mount.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PatchImpactReport {
    survivors: Vec<ReloadSurvivor>,
    entering: Vec<NodeId>,
    presentation: Vec<PresentationChange>,
    bundle_hash: Change<String>,
    bindgen_abi: Vec<AbiChange>,
    privacy: Vec<PrivacyChange>,
    privacy_generation: Change<u64>,
    gpu_quota: Option<Change<GpuAdmissionBudget>>,
}

impl PatchImpactReport {
    /// Reload decisions for retained identities.
    pub fn survivors(&self) -> &[ReloadSurvivor] {
        &self.survivors
    }

    /// Nodes entering the preview during reload.
    pub fn entering(&self) -> &[NodeId] {
        &self.entering
    }

    /// Property differences derived from style traces.
    pub fn presentation(&self) -> &[PresentationChange] {
        &self.presentation
    }

    /// SHA-256 digests of the compiled bundle bytes.
    pub fn bundle_hash(&self) -> &Change<String> {
        &self.bundle_hash
    }

    /// Changes to the generated binding surface.
    pub fn bindgen_abi(&self) -> &[AbiChange] {
        &self.bindgen_abi
    }

    /// Changes in effective path redaction, without exposing path values.
    pub fn privacy(&self) -> &[PrivacyChange] {
        &self.privacy
    }

    /// Data store privacy generations around the reload.
    pub fn privacy_generation(&self) -> &Change<u64> {
        &self.privacy_generation
    }

    /// Present when a restricted preview's GPU reservation changes.
    pub fn gpu_quota(&self) -> Option<&Change<GpuAdmissionBudget>> {
        self.gpu_quota.as_ref()
    }
}

/// An independently mounted baseline owned by a preview session. Seed it with the
/// intended model, policy, and environment before asking for impact predictions.
#[derive(Debug)]
pub struct PatchPreview {
    tree: UiTree,
    store: DataStore,
    mount: MountedBundle,
}

impl PatchPreview {
    /// Takes ownership of an isolated mount and its backing tree and store.
    pub fn new(tree: UiTree, store: DataStore, mount: MountedBundle) -> Self {
        Self { tree, store, mount }
    }

    /// Retained tree belonging to the isolated preview.
    pub fn tree(&self) -> &UiTree {
        &self.tree
    }

    /// Model and privacy state used for the preview.
    pub fn store(&self) -> &DataStore {
        &self.store
    }

    /// Baseline bundle mounted into this tree and store.
    pub fn mount(&self) -> &MountedBundle {
        &self.mount
    }
}

/// Consume an isolated preview mount and apply the planned draft through the normal reload
/// path. Node IDs and resource decisions describe this preview's baseline and model.
/// The mount must come from the same ordered source projections as the snapshot.
/// `bindgen` supplies canonical ABI signatures by symbol for the linked before and after
/// modules, using the caller's pinned generation options and engine manifest.
pub fn preview_patch_impact(
    snapshot: &PatchSnapshot,
    plan: &PatchPlan,
    preview: PatchPreview,
    bindgen: impl FnMut(&CompiledModule) -> Result<BTreeMap<String, String>, String>,
) -> Result<PatchImpactReport, PatchError> {
    let policy = preview.mount.sandbox_policy().cloned();
    preview_patch_impact_with(
        snapshot,
        plan,
        preview,
        |draft| {
            let sources = snapshot.sources.iter().map(|(uri, source)| {
                let edited = draft.and_then(|drafts| drafts.get(uri)).unwrap_or(source);
                (uri.as_str(), edited.text())
            });
            load_candidate(snapshot, sources, policy.as_ref(), &[])
        },
        bindgen,
    )
}

/// Measures reload impact using a host's canonical package compiler and unchanged package inputs.
/// The `load` callback reproduces the pinned baseline with `None` and overlays drafts otherwise.
pub fn preview_patch_impact_with(
    snapshot: &PatchSnapshot,
    plan: &PatchPlan,
    preview: PatchPreview,
    mut load: impl FnMut(
        Option<&BTreeMap<String, crate::Source>>,
    ) -> Result<fret_data::UiBlueprint, String>,
    mut bindgen: impl FnMut(&CompiledModule) -> Result<BTreeMap<String, String>, String>,
) -> Result<PatchImpactReport, PatchError> {
    if plan.baseline != snapshot.baseline() || plan.edits.keys().ne(plan.drafts.keys()) {
        return Err(PatchError::Stale);
    }
    for (uri, draft) in &plan.drafts {
        let baseline = snapshot.sources.get(uri).ok_or(PatchError::Stale)?;
        let expected = baseline
            .apply(baseline.version(), &plan.edits[uri])
            .map_err(|_| PatchError::Stale)?;
        if draft.uri() != uri || draft.version() != expected.version() {
            return Err(PatchError::Stale);
        }
    }

    let PatchPreview {
        mut tree,
        mut store,
        mut mount,
    } = preview;
    let restricted = mount.sandbox_policy().is_some();
    let baseline = load(None).map_err(PatchError::Conflict)?;
    let before = mount.module().ok_or(PatchError::Stale)?;
    let mounted = before.documents();
    if baseline
        .source_snapshots
        .iter()
        .map(|source| (source.uri(), source.bytes()))
        .ne(mounted
            .source_snapshots
            .iter()
            .map(|source| (source.uri(), source.bytes())))
        || baseline
            .dependencies
            .iter()
            .map(projection_identity)
            .ne(mounted.dependencies.iter().map(projection_identity))
    {
        return Err(PatchError::Stale);
    }
    let candidate = load(Some(&plan.drafts)).map_err(PatchError::Conflict)?;
    let presentation_before = presentation(&mount, &tree, &store);
    let bundle_before = bundle_hash(before)?;
    let abi_before = bindgen(before).map_err(PatchError::Conflict)?;
    let gpu_before = mount.gpu_admission_budget();
    let privacy_before = privacy(&store);
    let generation_before = store.privacy_generation();

    store
        .reload_mount_with(&mut tree, &mut mount, candidate, &mut ())
        .map_err(|error| PatchError::Conflict(error.to_string()))?;
    let reload = mount
        .reload_impact()
        .ok_or_else(|| PatchError::Conflict("reload omitted survivor decisions".into()))?;
    let presentation_after = presentation(&mount, &tree, &store);
    let after = mount.module().ok_or(PatchError::Stale)?;
    let bundle_after = bundle_hash(after)?;
    let abi_after = bindgen(after).map_err(PatchError::Conflict)?;
    let gpu_after = mount.gpu_admission_budget();

    Ok(PatchImpactReport {
        survivors: reload.survivors.clone(),
        entering: reload.entering.clone(),
        bundle_hash: Change {
            before: bundle_before,
            after: bundle_after,
        },
        presentation: diff(presentation_before, presentation_after)
            .map(|((node, property), change)| PresentationChange {
                node,
                property,
                change,
            })
            .collect(),
        bindgen_abi: diff(abi_before, abi_after)
            .map(|(symbol, change)| AbiChange { symbol, change })
            .collect(),
        privacy: diff(privacy_before, privacy(&store))
            .map(|(path, change)| PrivacyChange { path, change })
            .collect(),
        privacy_generation: Change {
            before: generation_before,
            after: store.privacy_generation(),
        },
        gpu_quota: (restricted && gpu_before != gpu_after).then_some(Change {
            before: gpu_before,
            after: gpu_after,
        }),
    })
}

fn privacy(store: &DataStore) -> BTreeMap<String, bool> {
    store
        .inspect_paths(usize::MAX)
        .map(|(path, name, _)| (name.to_owned(), store.is_diagnostic_redacted(path)))
        .collect()
}

fn projection_identity(
    dependency: &fret_data::asset::AssetDependency,
) -> (
    &fret_data::asset::AssetUri,
    u32,
    &str,
    &fret_data::asset::ImportProjection,
) {
    (
        dependency.uri(),
        dependency.file_id(),
        dependency.namespace(),
        dependency.projection(),
    )
}

fn bundle_hash(module: &CompiledModule) -> Result<String, PatchError> {
    let bytes = module
        .fretb_bytes()
        .ok_or_else(|| PatchError::Conflict("missing ABI v1 bundle".into()))?;
    FretBundle::from_fretb(bytes, &Default::default())
        .map_err(|error| PatchError::Conflict(error.to_string()))?;
    Ok(crate::sha256(bytes))
}

fn presentation(
    mount: &MountedBundle,
    tree: &UiTree,
    store: &DataStore,
) -> BTreeMap<(NodeId, String), PresentationProperty> {
    let mut states = BTreeMap::new();
    for node in mount.live_nodes() {
        let Some(trace) = mount.style_trace(tree, store, node) else {
            continue;
        };
        for (property, value, origin, reads) in trace {
            let Some(value) = value else { continue };
            states.insert(
                (node, property.to_owned()),
                PresentationProperty {
                    origin,
                    value_digest: crate::sha256(format!("{value:?}").as_bytes()),
                    dependencies: reads
                        .into_iter()
                        .filter(|&path| !store.is_diagnostic_redacted(path))
                        .filter_map(|path| store.resolve_path(path).map(str::to_owned))
                        .collect(),
                },
            );
        }
    }
    states
}

fn diff<K: Ord + Clone, V: PartialEq>(
    mut before: BTreeMap<K, V>,
    mut after: BTreeMap<K, V>,
) -> impl Iterator<Item = (K, Change<Option<V>>)> {
    let keys: BTreeSet<_> = before.keys().chain(after.keys()).cloned().collect();
    keys.into_iter().filter_map(move |key| {
        let before = before.remove(&key);
        let after = after.remove(&key);
        (before != after).then_some((key, Change { before, after }))
    })
}
