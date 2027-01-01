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
    document: String,
    owner: String,
    path: Vec<usize>,
}

impl PatchPhysicalSite {
    /// Identifies a physical syntax node by its path within the document.
    pub fn new(document: String, owner: String, path: Vec<usize>) -> Self {
        Self {
            document,
            owner,
            path,
        }
    }

    /// URI of the physical source document.
    pub fn document(&self) -> &str {
        &self.document
    }

    /// Named enclosing declaration or `$module`.
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Child-node indices from the document root, excluding tokens.
    pub fn path(&self) -> &[usize] {
        &self.path
    }
}

/// Verified association between a definition and its use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchProjection {
    id: String,
    definition: PatchPhysicalSite,
    call_site: PatchPhysicalSite,
}

impl PatchProjection {
    /// Pairs the definition and call site under a host projection ID.
    pub fn new(id: String, definition: PatchPhysicalSite, call_site: PatchPhysicalSite) -> Self {
        Self {
            id,
            definition,
            call_site,
        }
    }

    /// Projection identity referenced by patch targets.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Source site shared by callers.
    pub fn definition(&self) -> &PatchPhysicalSite {
        &self.definition
    }

    /// Source site of this particular use.
    pub fn call_site(&self) -> &PatchPhysicalSite {
        &self.call_site
    }
}

/// Resolved host inputs that must remain unchanged between planning and approval.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchContext {
    ordered_projections: Vec<PatchProjection>,
    ordered_imports: Vec<PatchImport>,
    package_uris: BTreeMap<String, String>,
    descriptor_digest: String,
    profile_digest: String,
    catalog_digest: String,
    reflection_digest: String,
    lock_digests: BTreeMap<String, String>,
}

impl PatchContext {
    /// Sets the projection records in host resolution order.
    pub fn with_ordered_projections(mut self, ordered_projections: Vec<PatchProjection>) -> Self {
        self.ordered_projections = ordered_projections;
        self
    }

    /// Sets the resolved import edges in host order.
    pub fn with_ordered_imports(mut self, ordered_imports: Vec<PatchImport>) -> Self {
        self.ordered_imports = ordered_imports;
        self
    }

    /// Sets the physical backing identity by document URI, pinned for transaction approval.
    pub fn with_package_uris(mut self, package_uris: BTreeMap<String, String>) -> Self {
        self.package_uris = package_uris;
        self
    }

    /// Sets the fingerprint of the descriptor inputs.
    pub fn with_descriptor_digest(mut self, descriptor_digest: String) -> Self {
        self.descriptor_digest = descriptor_digest;
        self
    }

    /// Sets the fingerprint of the active compilation profile.
    pub fn with_profile_digest(mut self, profile_digest: String) -> Self {
        self.profile_digest = profile_digest;
        self
    }

    /// Sets the fingerprint of the resolved control catalog.
    pub fn with_catalog_digest(mut self, catalog_digest: String) -> Self {
        self.catalog_digest = catalog_digest;
        self
    }

    /// Sets the fingerprint of the host reflection data.
    pub fn with_reflection_digest(mut self, reflection_digest: String) -> Self {
        self.reflection_digest = reflection_digest;
        self
    }

    /// Sets the digests of the lock inputs used during resolution.
    pub fn with_lock_digests(mut self, lock_digests: BTreeMap<String, String>) -> Self {
        self.lock_digests = lock_digests;
        self
    }

    /// Projection records in host resolution order.
    pub fn ordered_projections(&self) -> &[PatchProjection] {
        &self.ordered_projections
    }

    /// Resolved import edges in host order.
    pub fn ordered_imports(&self) -> &[PatchImport] {
        &self.ordered_imports
    }

    /// Physical backing identity by document URI, pinned for transaction approval.
    pub fn package_uris(&self) -> &BTreeMap<String, String> {
        &self.package_uris
    }

    /// Fingerprint of the descriptor inputs.
    pub fn descriptor_digest(&self) -> &str {
        &self.descriptor_digest
    }

    /// Fingerprint of the active compilation profile.
    pub fn profile_digest(&self) -> &str {
        &self.profile_digest
    }

    /// Fingerprint of the resolved control catalog.
    pub fn catalog_digest(&self) -> &str {
        &self.catalog_digest
    }

    /// Fingerprint of the host reflection data.
    pub fn reflection_digest(&self) -> &str {
        &self.reflection_digest
    }

    /// Digests of the lock inputs used during resolution.
    pub fn lock_digests(&self) -> &BTreeMap<String, String> {
        &self.lock_digests
    }
}

/// Resolved dependency edge captured for patch validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchImport {
    from: String,
    document: String,
    package: String,
    alias: Option<String>,
}

impl PatchImport {
    /// Records an import resolved by the host.
    pub fn new(from: String, document: String, package: String, alias: Option<String>) -> Self {
        Self {
            from,
            document,
            package,
            alias,
        }
    }

    /// URI of the importing document.
    pub fn from(&self) -> &str {
        &self.from
    }

    /// URI selected by import resolution.
    pub fn document(&self) -> &str {
        &self.document
    }

    /// Package providing the imported declaration surface.
    pub fn package(&self) -> &str {
        &self.package
    }

    /// Namespace introduced by the import, if any.
    pub fn alias(&self) -> Option<&str> {
        self.alias.as_deref()
    }
}

/// Immutable for the duration of planning; callers supply all physical read sources.
#[derive(Debug, Clone)]
pub struct PatchSnapshot {
    entry: String,
    sources: BTreeMap<String, Source>,
    context: PatchContext,
    catalog: DescriptorCatalog,
    tag_scopes: BTreeMap<String, TagScope>,
}

impl PatchSnapshot {
    /// Extracts the physical source revisions used to plan the patch.
    pub fn into_sources(self) -> BTreeMap<String, Source> {
        self.sources
    }

    /// Starts a snapshot with the entry URI, its physical sources and the descriptor catalog.
    pub fn new(
        entry: String,
        sources: BTreeMap<String, Source>,
        catalog: DescriptorCatalog,
    ) -> Self {
        Self {
            entry,
            sources,
            context: PatchContext::default(),
            catalog,
            tag_scopes: BTreeMap::new(),
        }
    }

    /// Adds or replaces one physical revision in this snapshot.
    pub fn insert_source(&mut self, source: Source) {
        self.sources.insert(source.uri().to_owned(), source);
    }

    /// Pins the physical backing identity for a document.
    pub fn pin_package_uri(&mut self, uri: String, identity: String) {
        self.context.package_uris.insert(uri, identity);
    }

    /// Sets the resolved host inputs pinned for approval.
    pub fn with_context(mut self, context: PatchContext) -> Self {
        self.context = context;
        self
    }

    /// Sets the per-document tag lookup scopes.
    pub fn with_tag_scopes(mut self, tag_scopes: BTreeMap<String, TagScope>) -> Self {
        self.tag_scopes = tag_scopes;
        self
    }

    /// URI of the source used as the compilation entry.
    pub fn entry(&self) -> &str {
        &self.entry
    }

    /// Physical source revisions keyed by document URI.
    pub fn sources(&self) -> &BTreeMap<String, Source> {
        &self.sources
    }

    /// Resolved host inputs pinned for approval.
    pub fn context(&self) -> &PatchContext {
        &self.context
    }

    /// Descriptors used to check tag and property contracts.
    pub fn catalog(&self) -> &DescriptorCatalog {
        &self.catalog
    }

    /// Per-document tag lookup scopes.
    pub fn tag_scopes(&self) -> &BTreeMap<String, TagScope> {
        &self.tag_scopes
    }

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
    document: String,
    owner: String,
    kind: PatchRole,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    site: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<Vec<usize>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    projection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    edit_scope: Option<PatchEditScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    batch_handle: Option<String>,
}

impl PatchTarget {
    /// Retargets the same declaration and syntax selector to another physical document.
    pub fn set_document(&mut self, document: String) {
        self.document = document;
    }

    /// Targets a named declaration before selecting a nested site.
    pub fn new(document: String, owner: String, kind: PatchRole) -> Self {
        Self {
            document,
            owner,
            kind,
            site: Vec::new(),
            path: None,
            projection: None,
            edit_scope: None,
            batch_handle: None,
        }
    }

    /// Sets the lexical chain of node handles.
    pub fn with_site(mut self, site: Vec<String>) -> Self {
        self.site = site;
        self
    }

    /// Sets the optional root-relative indices counting only syntax nodes.
    pub fn with_path(mut self, path: Vec<usize>) -> Self {
        self.path = Some(path);
        self
    }

    /// Sets the host projection ID for a site with two physical endpoints.
    pub fn with_projection(mut self, projection: String) -> Self {
        self.projection = Some(projection);
        self
    }

    /// Sets the endpoint to edit when targeting a projection.
    pub fn with_edit_scope(mut self, edit_scope: PatchEditScope) -> Self {
        self.edit_scope = Some(edit_scope);
        self
    }

    /// Sets the name assigned to an earlier insertion in this batch.
    pub fn with_batch_handle(mut self, batch_handle: String) -> Self {
        self.batch_handle = Some(batch_handle);
        self
    }

    /// Physical source URI containing the target.
    pub fn document(&self) -> &str {
        &self.document
    }

    /// Declaration name or `$module` for a file-level site.
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Required syntactic role of the selected node.
    pub fn kind(&self) -> PatchRole {
        self.kind
    }

    /// Lexical chain of node handles.
    pub fn site(&self) -> &[String] {
        &self.site
    }

    /// Optional root-relative indices counting only syntax nodes.
    pub fn path(&self) -> Option<&[usize]> {
        self.path.as_deref()
    }

    /// Host projection ID for a site with two physical endpoints.
    pub fn projection(&self) -> Option<&str> {
        self.projection.as_deref()
    }

    /// Endpoint to edit when targeting a projection.
    pub fn edit_scope(&self) -> Option<PatchEditScope> {
        self.edit_scope
    }

    /// Name assigned to an earlier insertion in this batch.
    pub fn batch_handle(&self) -> Option<&str> {
        self.batch_handle.as_deref()
    }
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
    presence: PatchPresence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    declaration: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    binding: Option<BindingMode>,
}

impl PatchExpect {
    /// Specifies the expected occupancy, declaration and binding of a slot.
    pub fn new(
        presence: PatchPresence,
        declaration: Option<String>,
        binding: Option<BindingMode>,
    ) -> Self {
        Self {
            presence,
            declaration,
            binding,
        }
    }

    /// Whether a matching declaration must already exist.
    pub fn presence(&self) -> PatchPresence {
        self.presence
    }

    /// Exact previous declaration text when present.
    pub fn declaration(&self) -> Option<&str> {
        self.declaration.as_deref()
    }

    /// Expected property binding mode when applicable.
    pub fn binding(&self) -> Option<BindingMode> {
        self.binding
    }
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
    kind: PatchRole,
    digest: String,
}

impl PatchNodeExpect {
    /// Pins a syntax role and source digest for a structural edit.
    pub fn new(kind: PatchRole, digest: String) -> Self {
        Self { kind, digest }
    }

    /// Required production before removal or replacement.
    pub fn kind(&self) -> PatchRole {
        self.kind
    }

    /// SHA-256 of the original node’s source bytes.
    pub fn digest(&self) -> &str {
        &self.digest
    }
}

/// `previous: null` requires insertion before the first sibling in this list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchBefore {
    parent: PatchTarget,
    anchor: PatchTarget,
    previous: Option<PatchTarget>,
}

impl PatchBefore {
    /// Describes the destination gap immediately before the anchor.
    pub fn new(parent: PatchTarget, anchor: PatchTarget, previous: Option<PatchTarget>) -> Self {
        Self {
            parent,
            anchor,
            previous,
        }
    }

    /// Container holding the destination list.
    pub fn parent(&self) -> &PatchTarget {
        &self.parent
    }

    /// Sibling immediately following the insertion point.
    pub fn anchor(&self) -> &PatchTarget {
        &self.anchor
    }

    /// Sibling required immediately before the insertion point.
    pub fn previous(&self) -> Option<&PatchTarget> {
        self.previous.as_ref()
    }
}

/// Expected original position of a node being moved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchNeighbors {
    parent: PatchTarget,
    previous: Option<PatchTarget>,
    next: Option<PatchTarget>,
}

impl PatchNeighbors {
    /// Pins both neighbors of a node in its original parent.
    pub fn new(
        parent: PatchTarget,
        previous: Option<PatchTarget>,
        next: Option<PatchTarget>,
    ) -> Self {
        Self {
            parent,
            previous,
            next,
        }
    }

    /// Container of the original sibling list.
    pub fn parent(&self) -> &PatchTarget {
        &self.parent
    }

    /// Preceding sibling, absent at the start.
    pub fn previous(&self) -> Option<&PatchTarget> {
        self.previous.as_ref()
    }

    /// Following sibling, absent at the end.
    pub fn next(&self) -> Option<&PatchTarget> {
        self.next.as_ref()
    }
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
    protocol: u32,
    baseline: String,
    ops: Vec<PatchOp>,
}

impl PatchBatch {
    /// Extracts the ordered operations without retaining the baseline.
    pub fn into_ops(self) -> Vec<PatchOp> {
        self.ops
    }

    /// Pins ordered operations to a protocol version and snapshot baseline.
    pub fn new(protocol: u32, baseline: String, ops: Vec<PatchOp>) -> Self {
        Self {
            protocol,
            baseline,
            ops,
        }
    }

    /// Patch protocol revision, currently 1.
    pub fn protocol(&self) -> u32 {
        self.protocol
    }

    /// Digest of all pinned inputs before editing.
    pub fn baseline(&self) -> &str {
        &self.baseline
    }

    /// Operations evaluated in order, including batch handle references.
    pub fn ops(&self) -> &[PatchOp] {
        &self.ops
    }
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
    baseline: String,
    approval: Option<String>,
    edits: BTreeMap<String, Vec<TextEdit>>,
    drafts: BTreeMap<String, Source>,
}

impl PatchPlan {
    /// Extracts the candidate revisions for independent verification.
    pub fn into_drafts(self) -> BTreeMap<String, Source> {
        self.drafts
    }

    /// Fingerprint of the snapshot used for planning.
    pub fn baseline(&self) -> &str {
        &self.baseline
    }

    /// Digest binding the batch to the semantically validated candidate, if checked.
    pub fn approval(&self) -> Option<&str> {
        self.approval.as_deref()
    }

    /// Original-revision byte edits grouped by physical document URI.
    pub fn edits(&self) -> &BTreeMap<String, Vec<TextEdit>> {
        &self.edits
    }

    /// Resulting source revisions for edited documents.
    pub fn drafts(&self) -> &BTreeMap<String, Source> {
        &self.drafts
    }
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
                .source_snapshot(dependency.file_id())
                .ok_or("missing verified source")?
                .bytes();
            Ok((dependency.uri().as_str(), sha256(bytes)))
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
