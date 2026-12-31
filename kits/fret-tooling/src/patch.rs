//! Revision-pinned source patches over physical CST sites.

mod address;
mod impact;
mod plan;

use std::collections::BTreeMap;

use fret_data::schema::{BindingMode, DescriptorCatalog};
use serde::{Deserialize, Serialize};

use crate::{Source, TextEdit, sha256};

use super::catalog::TagScope;

pub use impact::{
    AbiChange, Change, PatchImpactReport, PatchPreview, PresentationChange, PrivacyChange,
    ReloadDecision, ReloadEvidence, ReloadResetReason, ReloadResources, ReloadSurvivor,
    preview_patch_impact, preview_patch_impact_with,
};
pub use plan::{patch_approval, patch_declaration_digest, plan_patch};

use fret_syntax::{SyntaxKind as K, SyntaxNode};

macro_rules! roles {
    ($($role:ident => $kind:ident),+ $(,)?) => {
        /// Physical syntactic role of a patch target.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "kebab-case")]
        pub enum PatchRole {
            $(
                #[doc = concat!("Targets a `", stringify!($kind), "` syntax node.")]
                $role
            ),+
        }

        impl PatchRole {
            fn matches(self, node: &SyntaxNode) -> bool {
                match self {
                    Self::RichTextInlineList => plan::is_rich_text_inline_list(node),
                    Self::RichTextInline => plan::is_rich_text_inline(node),
                    _ => node.kind() == match self { $(Self::$role => K::$kind),+ },
                }
            }

            fn supports(kind: K) -> bool {
                [$(K::$kind),+].contains(&kind)
            }
        }
    };
}

roles!(
    Module => Module,
    Import => Import,
    Reexport => Reexport,
    Component => Component,
    CompParams => CompParams,
    ComponentBody => ComponentBody,
    Param => Param,
    SkinParam => SkinParam,
    State => State,
    Computed => Computed,
    Extern => Extern,
    Action => Action,
    Node => Node,
    NodeBody => NodeBody,
    Actuals => Actuals,
    Actual => Actual,
    RootSpread => RootSpread,
    Property => Property,
    Tokens => Tokens,
    TokenField => TokenField,
    TokenGroup => TokenGroup,
    Theme => Theme,
    ThemeField => ThemeField,
    ThemeGroup => ThemeGroup,
    Skin => Skin,
    SkinBody => SkinBody,
    SkinLeafBody => SkinLeafBody,
    SkinSpread => SkinSpread,
    PartSkin => PartSkin,
    WhenBlock => WhenBlock,
    ModOverride => ModOverride,
    ModBody => ModBody,
    ModPart => ModPart,
    ModPartBody => ModPartBody,
    Keyframes => Keyframes,
    Frame => Frame,
    Slot => Slot,
    Body => Body,
    ElseNode => ElseNode,
    FillSlot => FillSlot,
    IfNode => IfNode,
    ForNode => ForNode,
    MatchNode => MatchNode,
    NodeArm => NodeArm,
    On => On,
    Handler => Handler,
    EmitOp => EmitOp,
    SetOp => SetOp,
    Provide => Provide,
    Consume => Consume,
    Keymap => Keymap,
    CommandContext => CommandContext,
    ContextEntry => ContextEntry,
    DirectiveAttachment => DirectiveAttachment,
    Directive => Directive,
    DeclSuffix => DeclSuffix,
    EnumDecl => Enum,
    RecordDecl => Struct,
    Choreography => Choreo,
    TransitionEdge => Edge,
    RichTextInline => RecordField,
    RichTextInlineList => RecordExpr,
    RecordField => RecordField,
    PartSpec => PartSpec,
    ExportPart => ExportPart,
    OverridePart => OverridePart,
);

/// Which physical endpoint of a projected symbol receives the edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchEditScope {
    /// Edit the shared declaration.
    Definition,
    /// Edit the specific use of the declaration.
    CallSite,
}

/// A host-verified physical endpoint of a projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchPhysicalSite {
    /// URI of the physical source document.
    pub document: String,
    /// Named enclosing declaration or `$module`.
    pub owner: String,
    /// Child-node indices from the document root, excluding tokens.
    pub path: Vec<usize>,
}

/// Verified association between a definition and its use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchProjection {
    /// Projection identity referenced by patch targets.
    pub id: String,
    /// Source site shared by callers.
    pub definition: PatchPhysicalSite,
    /// Source site of this particular use.
    pub call_site: PatchPhysicalSite,
}

/// Resolved host inputs that must remain unchanged between planning and approval.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchContext {
    /// Projection records in host resolution order.
    pub ordered_projections: Vec<PatchProjection>,
    /// Resolved import edges in host order.
    pub ordered_imports: Vec<PatchImport>,
    /// Physical backing identity by document URI, pinned for transaction approval.
    pub package_uris: BTreeMap<String, String>,
    /// Fingerprint of the descriptor inputs.
    pub descriptor_digest: String,
    /// Fingerprint of the active compilation profile.
    pub profile_digest: String,
    /// Fingerprint of the resolved control catalog.
    pub catalog_digest: String,
    /// Fingerprint of the host reflection data.
    pub reflection_digest: String,
    /// Digests of the lock inputs used during resolution.
    pub lock_digests: BTreeMap<String, String>,
}

/// Resolved dependency edge captured for patch validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchImport {
    /// URI of the importing document.
    pub from: String,
    /// URI selected by import resolution.
    pub document: String,
    /// Package providing the imported declaration surface.
    pub package: String,
    /// Namespace introduced by the import, if any.
    pub alias: Option<String>,
}

/// Immutable for the duration of planning; callers supply all physical read sources.
#[derive(Debug, Clone, Default)]
pub struct PatchSnapshot {
    /// URI of the source used as the compilation entry.
    pub entry: String,
    /// Physical source revisions keyed by document URI.
    pub sources: BTreeMap<String, Source>,
    /// Resolved host inputs pinned for approval.
    pub context: PatchContext,
    /// Descriptors used to check tag and property contracts.
    pub catalog: DescriptorCatalog,
    /// Per-document tag lookup scopes.
    pub tag_scopes: BTreeMap<String, TagScope>,
}

impl PatchSnapshot {
    /// Hashes the entry, source revisions, host context, descriptors and tag scopes.
    pub fn baseline(&self) -> String {
        let revisions: Vec<_> = self
            .sources
            .iter()
            .map(|(uri, doc)| (uri, doc.version()))
            .collect();
        let descriptors: Vec<_> = self
            .catalog
            .iter()
            .map(|descriptor| {
                descriptor
                    .try_digest()
                    .expect("descriptors are validated on catalog registration")
            })
            .collect();
        let scopes: Vec<_> = self
            .tag_scopes
            .iter()
            .map(|(uri, scope)| {
                (
                    uri,
                    &scope.package,
                    &scope.aliases,
                    &scope.imports,
                    &scope.import_packages,
                )
            })
            .collect();
        let pinned = (&self.entry, revisions, &self.context, descriptors, scopes);
        sha256(&serde_json::to_vec(&pinned).expect("snapshot metadata is JSON serializable"))
    }
}

/// Physical document and named declaration (`$module` for the module itself).
/// Use a lexical handle chain or a node-only CST path from the root. Paths are valid only under the batch's exact baseline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchTarget {
    /// Physical source URI containing the target.
    pub document: String,
    /// Declaration name or `$module` for a file-level site.
    pub owner: String,
    /// Required syntactic role of the selected node.
    pub kind: PatchRole,
    /// Lexical chain of node handles.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub site: Vec<String>,
    /// Optional root-relative indices counting only syntax nodes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<Vec<usize>>,
    /// Host projection ID for a site with two physical endpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection: Option<String>,
    /// Endpoint to edit when targeting a projection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit_scope: Option<PatchEditScope>,
    /// Name assigned to an earlier insertion in this batch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_handle: Option<String>,
}

/// Required initial occupancy of a declaration slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchPresence {
    /// An existing declaration must match the supplied expectation.
    Present,
    /// No declaration may occupy this slot.
    Absent,
}

/// Preconditions for editing a named slot in the original source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchExpect {
    /// Whether a matching declaration must already exist.
    pub presence: PatchPresence,
    /// Exact previous declaration text when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declaration: Option<String>,
    /// Expected property binding mode when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<BindingMode>,
}

/// Location of a property assignment within a declaration or node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PatchPropertySlot {
    /// A property in a skin, `when`, part or frame. Dot segments address record fields.
    Bare {
        /// Property key followed by optional record field names.
        property: String,
    },
    /// A named node argument. Dot segments address record fields within its value.
    Actual {
        /// Argument key followed by optional record field names.
        property: String,
    },
}

/// The exact old role and SHA-256 of the CST node's physical bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchNodeExpect {
    /// Required production before removal or replacement.
    pub kind: PatchRole,
    /// SHA-256 of the original node’s source bytes.
    pub digest: String,
}

/// `previous: null` requires insertion before the first sibling in this list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchBefore {
    /// Container holding the destination list.
    pub parent: PatchTarget,
    /// Sibling immediately following the insertion point.
    pub anchor: PatchTarget,
    /// Sibling required immediately before the insertion point.
    pub previous: Option<PatchTarget>,
}

/// Expected original position of a node being moved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchNeighbors {
    /// Container of the original sibling list.
    pub parent: PatchTarget,
    /// Preceding sibling, absent at the start.
    pub previous: Option<PatchTarget>,
    /// Following sibling, absent at the end.
    pub next: Option<PatchTarget>,
}

/// One structural source edit with explicit preconditions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
pub enum PatchOp {
    /// Insert or replace a property or nested record field.
    SetProperty {
        /// Node or visual rule containing the property.
        target: PatchTarget,
        /// Assignment form and dotted field path.
        slot: PatchPropertySlot,
        /// Required prior declaration and binding mode.
        expect: PatchExpect,
        /// Source fragment for the new assignment.
        replacement: String,
    },
    /// Add or replace a retained state declaration.
    UpdateState {
        /// State declaration or its owning scope.
        target: PatchTarget,
        /// State identifier the replacement must preserve.
        name: String,
        /// Required prior state declaration.
        expect: PatchExpect,
        /// Complete state declaration fragment.
        replacement: String,
    },
    /// Add or change a parameter’s default expression.
    UpdateDefault {
        /// Parameter or its containing declaration.
        target: PatchTarget,
        /// Parameter whose default is being changed.
        name: String,
        /// Required previous default expression or absence.
        expect: PatchExpect,
        /// Source expression for the new default.
        replacement: String,
    },
    /// Add or replace a computed declaration.
    UpdateComputed {
        /// Computed declaration or its owning scope.
        target: PatchTarget,
        /// Derived value name the replacement must preserve.
        name: String,
        /// Required previous computed declaration.
        expect: PatchExpect,
        /// Complete computed declaration fragment.
        replacement: String,
    },
    /// Expose a public part on a node.
    AddEndpoint {
        /// Node receiving the export attachment.
        target: PatchTarget,
        /// Name of the exposed part.
        endpoint: String,
        /// Required prior endpoint occupancy.
        expect: PatchExpect,
        /// Source fragment declaring the export.
        replacement: String,
    },
    /// Create a sibling immediately before a specified anchor.
    InsertBefore {
        /// Destination list and adjacent siblings.
        expect: Box<PatchBefore>,
        /// Source fragment to insert into the list.
        replacement: String,
        /// Optional batch-local name for the inserted syntax.
        handle: Option<String>,
    },
    /// Relocate an existing node within the source structure.
    Move {
        /// Node to detach and reinsert.
        target: PatchTarget,
        /// Required original parent and adjacent siblings.
        expect: Box<PatchNeighbors>,
        /// Verified insertion point in the destination list.
        destination: Box<PatchBefore>,
    },
    /// Delete an existing syntax node.
    Remove {
        /// Physical node to remove.
        target: PatchTarget,
        /// Required role and digest of the removed node.
        expect: PatchNodeExpect,
    },
    /// Substitute a new fragment for an existing node.
    Replace {
        /// Physical node being replaced.
        target: PatchTarget,
        /// Required role and digest before substitution.
        expect: PatchNodeExpect,
        /// New source fragment parsed in the parent context.
        replacement: String,
    },
}

/// Ordered source operations planned against a single snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchBatch {
    /// Patch protocol revision, currently 1.
    pub protocol: u32,
    /// Digest of all pinned inputs before editing.
    pub baseline: String,
    /// Operations evaluated in order, including batch handle references.
    pub ops: Vec<PatchOp>,
}

/// Failure resolving or validating a patch request.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PatchError {
    /// Pinned source or projection metadata no longer matches.
    #[error("patch baseline or projection is stale")]
    Stale,
    /// Multiple physical targets or declarations match the request.
    #[error("ambiguous physical target or slot: {0}")]
    Ambiguous(String),
    /// An operation violates a precondition or conflicts with another edit.
    #[error("patch conflict: {0}")]
    Conflict(String),
}

/// Drafts and edits are returned together. Syntax-only previews have no approval.
#[derive(Debug, Clone)]
pub struct PatchPlan {
    /// Fingerprint of the snapshot used for planning.
    pub baseline: String,
    /// Digest binding the batch to the semantically validated candidate, if checked.
    pub approval: Option<String>,
    /// Original-revision byte edits grouped by physical document URI.
    pub edits: BTreeMap<String, Vec<TextEdit>>,
    /// Resulting source revisions for edited documents.
    pub drafts: BTreeMap<String, Source>,
}

/// Compiles the candidate and returns a digest of all inputs read during verification.
/// The digest includes newly resolved imports as well as the original sources.
pub type SemanticValidator<'a> =
    dyn FnMut(&BTreeMap<String, String>) -> Result<String, String> + 'a;

/// Compiles a complete candidate snapshot through `fret-data`'s Fret loader and compiler.
pub fn validate_patch_compile(
    snapshot: &PatchSnapshot,
    candidate: &BTreeMap<String, String>,
    custom_tags: &[fret_data::patch::CustomTagSpec],
) -> Result<String, String> {
    let blueprint = load_candidate(
        snapshot,
        candidate
            .iter()
            .map(|(uri, text)| (uri.as_str(), text.as_str())),
        None,
        custom_tags,
    )?;
    let compiled = blueprint
        .compile(custom_tags)
        .map_err(|error| error.to_string())?;
    let sources = compiled.documents();
    let reads = sources
        .dependencies
        .iter()
        .map(|dependency| {
            let bytes = sources
                .source_snapshot(dependency.file_id)
                .ok_or("missing verified source")?
                .bytes();
            Ok((dependency.uri.as_str(), sha256(bytes)))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(sha256(
        &serde_json::to_vec(&reads).expect("verified sources are JSON serializable"),
    ))
}

fn load_candidate<'a>(
    snapshot: &PatchSnapshot,
    sources: impl IntoIterator<Item = (&'a str, &'a str)>,
    policy: Option<&fret_data::SandboxPolicy>,
    custom_tags: &[fret_data::patch::CustomTagSpec],
) -> Result<fret_data::UiBlueprint, String> {
    use fret_data::asset::{
        AssetBytes, AssetLoadMode, AssetLoader, AssetLoaderConfig, LoadOutcome,
        MemoryAssetProvider, PackageRoots,
    };

    let sources: Vec<_> = sources.into_iter().collect();
    let uris = std::iter::once(snapshot.entry.as_str()).chain(sources.iter().map(|(uri, _)| *uri));
    let declared_package = |uri: &str| {
        let package = snapshot.tag_scopes.get(uri)?.package.as_str();
        (package.starts_with('@')
            && uri
                .strip_prefix(package)
                .is_some_and(|path| path.starts_with('/')))
        .then_some(package)
    };
    let mut roots = PackageRoots::new();
    for package in uris.clone().filter_map(declared_package) {
        roots.insert(package).map_err(|error| error.to_string())?;
    }
    for uri in uris {
        // Self-contained snapshots can omit tag scopes. A scoped package URI
        // still has a file path after both package segments.
        if declared_package(uri).is_none()
            && uri.starts_with('@')
            && let Some((scope, tail)) = uri.split_once('/')
            && let Some((package, _)) = tail.split_once('/')
            && !roots.iter().any(|root| root == scope)
        {
            roots
                .insert(&format!("{scope}/{package}"))
                .map_err(|error| error.to_string())?;
        }
    }
    let entry = roots
        .resolve(&snapshot.entry)
        .map_err(|error| error.to_string())?;
    let mut provider = MemoryAssetProvider::new(roots);
    for (uri, text) in sources {
        provider
            .insert(
                uri,
                AssetBytes::Shared(std::sync::Arc::from(text.as_bytes())),
            )
            .map_err(|error| error.to_string())?;
    }
    let mut store = fret_data::SourceStore::default();
    let mut loader = AssetLoader::new(&mut provider, &mut store)
        .with_config(AssetLoaderConfig::default().with_load_mode(AssetLoadMode::Document))
        .with_custom_tags(custom_tags);
    if let Some(policy) = policy {
        loader = loader.with_policy(policy);
    }
    let loaded = loader.load(&entry);
    match loaded.map_err(|error| error.to_string())? {
        LoadOutcome::Ready(blueprint) => Ok(blueprint),
        LoadOutcome::Pending { uris, .. } => {
            Err(format!("candidate has unresolved imports: {uris:?}"))
        }
    }
}

/// Plans a Fret patch batch and approves it through `fret-data`'s real Fret compiler.
pub fn plan_patch_checked(
    snapshot: &PatchSnapshot,
    batch: &PatchBatch,
    custom_tags: &[fret_data::patch::CustomTagSpec],
) -> Result<PatchPlan, PatchError> {
    let mut validate = |candidate: &BTreeMap<String, String>| {
        validate_patch_compile(snapshot, candidate, custom_tags)
    };
    plan_patch(snapshot, batch, Some(&mut validate))
}
