//! Hostless `@fret(1)` package manifest, Cargo-style lint engine, canonical pure-Rust
//! BLAKE3 hashing, and `.fretb` / `.fretpak` compilation frontend.
#![forbid(unsafe_code)]
#![warn(missing_docs, missing_debug_implementations)]

pub mod catalog;
pub mod diagnostics;
pub mod fmt;
pub mod hir;
mod hir_emit;
pub mod hir_lint;
mod json;
mod library_api;
mod lint_facts;
pub mod manifest;
mod material;
mod public_interface;
pub mod query;
pub mod sema;
pub mod streaming;

pub use diagnostics::{
    BUILTIN_LINT_RULES, CompilerDiagnostic, LintGroup, LintLevel, LintRuleSpec, LintSetting,
    RelatedSpan, RelatedSpans, ResolvedLintConfig, Severity, find_lint_rule, is_hard_error_code,
};
pub use fmt::{
    FormatError, FormatOptions, MAX_INDENT_WIDTH, TextEdit, format_edits,
    format_edits_with_options, format_source, format_source_with_options,
};
pub use fret_loader::blake3;
pub use fret_loader::blake3::{
    Blake3Hasher, DOMAIN_PKGID, blake3_64, blake3_128, blake3_128_domain, blake3_hash,
};
pub use library_api::{
    EventField, LibraryApiSnapshot, LibraryParameter, LibrarySymbol, NamedLibraryParameter,
    ParameterDirection, diff_library_api,
};
pub use manifest::{
    ControlsSpec, CursorAssetSpec, DependencySpec, FontFamilySpec, FontFileSpec, I18nSpec,
    LOCKFILE_FILENAME, MANIFEST_FILENAME, ManifestUsageReport, MemoryPackageFs, ModTargetSpec,
    PackageFs, PackageManifest, PackageRole, RecordingPackageFs, SemVer, SemVerRange,
    WorkspaceManifest, discover_package_root, lint_manifest, lint_workspace_unused_dependencies,
    normalize_contained_path, parse_manifest, parse_manifest_with_options, parse_semver,
    parse_target_version_range,
};
pub use material::{
    MaterialAbi, MaterialShaderParam, MaterialShaderParamType, MaterialShaderRef,
    MaterialShaderSite,
};
pub use public_interface::{
    ForwardedRoot, HostBusMember, HostBusNamespaces, PublicEntryInterface, PublicInterfaceModel,
    PublicType, PublicTypeGraph,
};
pub use query::{CompiledLibrary, SharedCompiledLibraries};

/// Builds a `BTreeMap` by direct insertion, avoiding `BTreeMap::from_iter`'s
/// per-iterator `slice::sort` monomorphization bloat and temporary `Vec`.
pub(crate) fn collect_btree_map<K: Ord, V>(
    iter: impl IntoIterator<Item = (K, V)>,
) -> std::collections::BTreeMap<K, V> {
    let mut map = std::collections::BTreeMap::new();
    for (k, v) in iter {
        map.insert(k, v);
    }
    map
}

/// Builds a `BTreeSet` by direct insertion, avoiding `BTreeSet::from_iter`'s
/// per-iterator `slice::sort` monomorphization bloat and temporary `Vec`.
pub(crate) fn collect_btree_set<T: Ord>(
    iter: impl IntoIterator<Item = T>,
) -> std::collections::BTreeSet<T> {
    let mut set = std::collections::BTreeSet::new();
    for item in iter {
        set.insert(item);
    }
    set
}

/// Parses a `.fret` source module via `fret-syntax` and converts syntax diagnostics into
/// structured `CompilerDiagnostic` records.
pub fn parse_module_source(
    path: &str,
    source: &str,
) -> (fret_syntax::Parse, Vec<CompilerDiagnostic>) {
    diagnose_module(path, fret_syntax::parse(source))
}

fn diagnose_module(
    path: &str,
    parsed: fret_syntax::Parse,
) -> (fret_syntax::Parse, Vec<CompilerDiagnostic>) {
    let diags = module_syntax_diagnostics(&parsed)
        .into_iter()
        .map(|d| d.into_compiler(path, &parsed, false))
        .collect();
    (parsed, diags)
}

/// The binder syntax of a fill, independent of the destination slot signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillSyntaxError {
    /// Explicit parentheses with no arguments.
    EmptyBinders,
    /// Mixing positional arguments and named arguments.
    MixedBinders,
    /// A named payload field occurs more than once.
    DuplicateField,
    /// More than one field binds the same local name.
    DuplicateBinder,
}

impl FillSyntaxError {
    /// Frozen specification diagnostic code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::EmptyBinders | Self::DuplicateField => "E410",
            Self::MixedBinders => "E101",
            Self::DuplicateBinder => "E207",
        }
    }

    /// Diagnostic text shared by compiler and source tools.
    pub const fn message(self) -> &'static str {
        match self {
            Self::EmptyBinders => "omit parentheses for a fill with no binders",
            Self::MixedBinders => "cannot mix named and positional fill arguments",
            Self::DuplicateField => "duplicate slot payload field in fill",
            Self::DuplicateBinder => "duplicate local binder in fill",
        }
    }
}

/// A parser diagnostic or a fill-specific classification at a source range.
#[derive(Debug)]
pub enum ModuleSyntaxDiagnostic<'a> {
    /// A diagnostic unmodified from the syntax parser.
    Parser(&'a fret_syntax::Diagnostic),
    /// A diagnostic specific to fill binders in the recovered syntax tree.
    Fill {
        /// The syntax error.
        error: FillSyntaxError,
        /// The relevant argument or closing parenthesis.
        range: fret_syntax::TextRange,
        /// First occurrence when two arguments introduce the same binding.
        first: Option<fret_syntax::TextRange>,
    },
}

impl ModuleSyntaxDiagnostic<'_> {
    /// Contextual parser guidance shared by package and loose-source checks.
    pub fn guidance(&self, parsed: &fret_syntax::Parse) -> Option<(&'static str, &'static str)> {
        use fret_syntax::DiagnosticCode as D;
        let Self::Parser(d) = self else { return None };
        let tail = parsed.source().get(d.range().start as usize..)?;
        if d.code() == D::UnexpectedToken
            && tail.starts_with("fill")
            && d.message() == "node head items must precede structural children"
        {
            return Some((
                "a named fill cannot follow bare children",
                "Wrap the default slot children in `fill { ... }` alongside `fill prefix { ... }`.",
            ));
        }
        None
    }

    fn into_compiler(
        self,
        path: &str,
        parsed: &fret_syntax::Parse,
        mod_source: bool,
    ) -> CompilerDiagnostic {
        use fret_syntax::{BuiltinDirective, DiagnosticCode as D};
        let guidance = self.guidance(parsed);
        let (code, message, range, first) = match self {
            Self::Fill {
                error,
                range,
                first,
            } => (error.code(), error.message(), range, first),
            Self::Parser(d) => {
                let code = if mod_source
                    && d.code() == D::ForbiddenSkinDirective
                    && matches!(
                        parsed
                            .source()
                            .get(d.range().start as usize..d.range().end as usize)
                            .and_then(BuiltinDirective::from_name),
                        Some(
                            BuiltinDirective::Wire
                                | BuiltinDirective::ItemGroup
                                | BuiltinDirective::Theme
                        )
                    ) {
                    "E507"
                } else if d.code() == D::UnsupportedGrammarRevision {
                    "E102"
                } else {
                    d.spec_code().unwrap_or("E101")
                };
                (code, d.message(), d.range(), d.related().first().copied())
            }
        };
        let mut diagnostic =
            CompilerDiagnostic::error(code, path, Some((range.start, range.end)), message);
        if let Some((message, help)) = guidance {
            diagnostic.message = message.into();
            diagnostic.suggestion = Some(help.into());
        }
        if let Some(first) = first {
            diagnostic.related_spans = RelatedSpan {
                path: path.into(),
                span: (first.start, first.end),
                message: "first declaration here".into(),
            }
            .into();
        }
        diagnostic
    }
}

/// Classifies fill binder syntax consistently for compilation, formatting, and editor feedback.
pub fn module_syntax_diagnostics(parsed: &fret_syntax::Parse) -> Vec<ModuleSyntaxDiagnostic<'_>> {
    use FillSyntaxError as F;
    use fret_syntax::{
        DiagnosticCode as D, SyntaxKind as K,
        ast::{self, AstNode},
    };
    use std::collections::BTreeSet;

    let mut diagnostics = Vec::new();
    let mut empty = BTreeSet::new();
    let mut mixed = BTreeSet::new();
    for fill in parsed.root().descendants().filter_map(ast::FillSlot::cast) {
        let mut items = fill
            .syntax()
            .children_with_tokens()
            .filter(|item| !item.kind().is_trivia() && !item.range().is_empty());
        if items.find(|item| item.kind() == K::LParen).is_some()
            && let Some(closer) = items.next().filter(|item| item.kind() == K::RParen)
        {
            let range = closer.range();
            empty.insert(range.start);
            diagnostics.push(ModuleSyntaxDiagnostic::Fill {
                error: F::EmptyBinders,
                first: None,
                range,
            });
            continue;
        }
        let mut fields = BTreeSet::new();
        let mut locals = sema::UniqueDeclTable::default();
        let mut previous_named = None;
        for arg in fill.arguments() {
            let field = arg.key().and_then(|key| key.identifier());
            let binder = arg.binder().and_then(|binder| binder.identifier());
            let named = field.is_some();
            let head = field.as_ref().or(binder.as_ref());
            if let Some(head) = head
                && previous_named
                    .replace(named)
                    .is_some_and(|previous| previous != named)
            {
                let range = head.range();
                mixed.insert(range.start);
                diagnostics.push(ModuleSyntaxDiagnostic::Fill {
                    error: F::MixedBinders,
                    first: None,
                    range,
                });
            }
            if let Some(field) = field.filter(|token| !fields.insert(token.text().to_owned())) {
                diagnostics.push(ModuleSyntaxDiagnostic::Fill {
                    error: F::DuplicateField,
                    range: field.range(),
                    first: None,
                });
            } else if let Some(binder) = binder {
                let range = binder.range();
                if let Some((start, end)) =
                    locals.bind(binder.text().to_owned(), (range.start, range.end))
                {
                    diagnostics.push(ModuleSyntaxDiagnostic::Fill {
                        error: F::DuplicateBinder,
                        range,
                        first: Some(fret_syntax::TextRange::new(start, end)),
                    });
                }
            }
        }
    }
    diagnostics.extend(
        parsed
            .diagnostics()
            .iter()
            .filter(|diagnostic| {
                let start = &diagnostic.range().start;
                !match diagnostic.code() {
                    D::InvalidIdentifier => empty.contains(start),
                    D::UnexpectedToken => {
                        mixed.contains(start) && diagnostic.message() == F::MixedBinders.message()
                    }
                    _ => false,
                }
            })
            .map(ModuleSyntaxDiagnostic::Parser),
    );
    diagnostics.sort_by_key(|diagnostic| match diagnostic {
        ModuleSyntaxDiagnostic::Fill { range, .. } => range.start,
        ModuleSyntaxDiagnostic::Parser(diagnostic) => diagnostic.range().start,
    });
    // Recovery treats a spread as a malformed property (key, colon, value).
    // Report the contextual repair once at the offending ellipsis.
    diagnostics.dedup_by(|a, b| {
        matches!((&*a, &*b),
            (ModuleSyntaxDiagnostic::Parser(left), ModuleSyntaxDiagnostic::Parser(right))
                if left.range().start == right.range().start && a.guidance(parsed).is_some()
        )
    });
    diagnostics
}

mod component_contracts;
mod emit;
mod model;
pub mod semver_check;

pub use component_contracts::{
    ComponentContract, ComponentContracts, SlotCardinality, SlotContract, SlotField,
};
pub use fret_loader::schema::CONTROLLER_KEYWORDS;
pub use semver_check::{AbiSnapshot, ExportedTokenAbi, HostSlotPresence, diff_app_abi};
pub use streaming::{
    StreamingCompileContext, StreamingCompileOutcome, StreamingCompiler, StreamingProgress,
};

/// Canonical closed built-in property and dot-enum tables shared with runtime parity tests.
pub mod contract {
    pub use crate::model::nodes::{
        BUILTIN_PROPERTY_KEYWORDS, COMMON_PROPERTIES, ELEMENT_PROPERTIES, PropertyAuthoringContext,
        native_property_allowed, property_keywords,
    };
    pub use fret_loader::schema::{
        AnchorSizeKeyword, AuthoringSchema, CAP_A11Y, CAP_LAYOUT, CAP_MOTION, CAP_PAINT,
        CAP_TYPOGRAPHY, CONTROLLER_KEYWORDS, ContainerAxisKeyword, DirectiveArgument,
        DirectiveSchema, DirectiveTarget, MathIntrinsic, MathSignature, PRELUDE_ENUMS, QueryField,
        QueryRoot,
    };
}

/// Compilation and packaging policy supplied by the host.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CompileOptions {
    /// Loader limits the compiler uses to verify its emitted artifacts.
    pub mount_profile: fret_loader::MountProfile,
    /// Whether to assemble a flat `.fretpak` alongside a Mod's `.fretb`.
    pub pack_mod: bool,
    /// Treats a projected library entry preview as a library export surface for
    /// open `@wire` / `state_scope` compound sub-parts.
    pub projected_library_entry: bool,
    lints: LintOptions,
}

#[derive(Debug, Clone, Default)]
enum LintOptions {
    #[default]
    Default,
    Overrides(Vec<(String, LintLevel)>),
    StandalonePolicy(ResolvedLintConfig),
}

impl CompileOptions {
    /// Whether session defaults may supply a lint policy for this request.
    pub fn uses_default_lints(&self) -> bool {
        matches!(self.lints, LintOptions::Default)
    }

    fn lint_overrides(&self) -> &[(String, LintLevel)] {
        match &self.lints {
            LintOptions::Overrides(flags) => flags,
            _ => &[],
        }
    }

    /// Applies ordered command-line lint settings to the selected package only.
    #[must_use]
    pub fn with_lint_overrides(mut self, overrides: Vec<(String, LintLevel)>) -> Self {
        self.lints = LintOptions::Overrides(overrides);
        self
    }

    /// Reuses a prevalidated policy on a synthetic manifest with no authored lints.
    /// The policy already includes the command-line settings.
    #[must_use]
    pub fn with_standalone_lint_policy(mut self, policy: ResolvedLintConfig) -> Self {
        self.lints = LintOptions::StandalonePolicy(policy);
        self
    }

    /// Selects the admission profile used to verify emitted artifacts.
    #[must_use]
    pub fn with_mount_profile(mut self, mount_profile: fret_loader::MountProfile) -> Self {
        self.mount_profile = mount_profile;
        self
    }

    /// Controls whether compilation also assembles a flat Mod archive.
    #[must_use]
    pub fn with_pack_mod(mut self, pack_mod: bool) -> Self {
        self.pack_mod = pack_mod;
        self
    }

    /// Marks an entry projection sourced from a `role = "library"` manifest so
    /// exported compound sub-parts retain library contract semantics.
    #[must_use]
    pub fn with_projected_library_entry(mut self, projected_library_entry: bool) -> Self {
        self.projected_library_entry = projected_library_entry;
        self
    }
}

impl Default for CompileOptions {
    fn default() -> Self {
        Self {
            mount_profile: fret_loader::MountProfile::default(),
            pack_mod: true,
            projected_library_entry: false,
            lints: LintOptions::Default,
        }
    }
}

/// Result of linking, checking, and (for Apps and Mods) encoding a package.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct CompileOutput {
    /// Source, manifest, lint, and binary diagnostics in deterministic order.
    pub diagnostics: Vec<CompilerDiagnostic>,
    /// Verified unsigned bundle when compilation succeeds for an App or Mod.
    pub fretb: Option<Vec<u8>>,
    /// Verified flat archive for a Mod when packing is enabled.
    pub fretpak: Option<Vec<u8>>,
    /// App ABI baseline for `fret semver-check`.
    pub abi_snapshot: Option<AbiSnapshot>,
    /// Public source API of a successfully checked library for `fret api-check`.
    pub library_api_snapshot: Option<LibraryApiSnapshot>,
    /// Checked public package bindings, component ports and their types.
    pub public_interface: Option<PublicInterfaceModel>,
    /// Resolved source contracts, populated by [`compile_package_with_contracts`].
    pub component_contracts: ComponentContracts,
    /// Resolved module identities and imports, populated by [`compile_package_with_contracts`].
    pub source_links: std::collections::BTreeMap<String, SourceModuleLink>,
    /// Resolved asset paths relative to their owning package, keyed by package directory.
    /// Populated for every successful compilation, including library checks and calls
    /// that omit source contracts. Atlas sprites retain their sub-URI.
    pub asset_paths: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    /// Checked custom shader references, ordered by exact host material name.
    /// Includes linked imports, skins, conditional directives and Mod overrides.
    pub material_shaders: Vec<MaterialShaderRef>,
    /// Lint levels for the selected package after resolving workspace inheritance.
    pub lints: ResolvedLintConfig,
    /// Linked names and payload types for host adapters using the compiled App.
    pub host_types: HostTypes,
    /// Source-only locations for rendered template records, outside the binary image.
    pub node_sources: Vec<NodeSource>,
    /// Package name and relative module path of each emitted top-level state or computed owner.
    pub global_sources: std::collections::BTreeMap<u16, String>,
    /// Checked declaration spans, in emission order, for static source admission.
    /// A declaration instantiated more than once contributes once per emitted specialization.
    pub projected_sources: Vec<ProjectedSource>,
    /// Source-only locations of handler emission arguments, keyed by expression DAG.
    pub emit_sources: Vec<EmitSource>,
    /// Lexically resolved `row_template` string references mapped to ROM entry names.
    pub row_templates: Vec<RowTemplateEntry>,
    /// ROM entry names emitted solely to support non-root `row_template` targets.
    pub internal_row_entries: Vec<String>,
    /// Usage inside the selected package, suitable for manifest linting.
    pub usage: ManifestUsageReport,
    /// Verified SVG icon payloads (`kind == 1`), keyed by their 16-byte BLAKE3 digest.
    pub icon_assets: Vec<([u8; 16], Vec<u8>)>,
}

/// Byte range of a handler emission argument in its source module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmitSource {
    pub(crate) dag: u32,
    pub(crate) path: String,
    pub(crate) span: (u32, u32),
}

impl EmitSource {
    /// Associates a compiled expression with its source span.
    pub const fn new(dag: u32, path: String, span: (u32, u32)) -> Self {
        Self { dag, path, span }
    }

    /// Expression DAG index in the compiled bundle.
    pub const fn dag(&self) -> u32 {
        self.dag
    }

    /// Normalized compiler input path of the source module.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Inclusive start and exclusive end byte offsets.
    pub const fn span(&self) -> (u32, u32) {
        self.span
    }
}

/// Linker provenance for a source module, keyed by its normalized compiler input path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceModuleLink {
    pub(crate) package: String,
    pub(crate) package_root: String,
    pub(crate) imports: std::collections::BTreeMap<String, String>,
}

impl SourceModuleLink {
    /// Records the package and resolved imports of a source module.
    pub const fn new(
        package: String,
        package_root: String,
        imports: std::collections::BTreeMap<String, String>,
    ) -> Self {
        Self {
            package,
            package_root,
            imports,
        }
    }

    /// The owning package's declared identity.
    pub fn package(&self) -> &str {
        &self.package
    }

    /// Normalized compiler input path of the owning package directory.
    pub fn package_root(&self) -> &str {
        &self.package_root
    }

    /// Authored import specifiers and the normalized compiler paths they resolve to.
    pub const fn imports(&self) -> &std::collections::BTreeMap<String, String> {
        &self.imports
    }
}

/// Directory identities resolved from the package graph before module analysis.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct PackageResolution {
    /// Package manifests keyed by normalized directory.
    pub manifests: std::collections::BTreeMap<String, PackageManifest>,
    /// Dependency names and their selected directories, keyed by the importing directory.
    /// Includes explicit targets whose manifests could not be loaded.
    pub dependencies:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
}

/// Resolves packages for source tools without loading or validating their modules.
#[must_use]
pub fn resolve_packages(fs: &dyn PackageFs, package_root: &str) -> PackageResolution {
    query::resolve_packages(fs, package_root)
}

/// A lexically resolved `row_template` reference from an authored module to a ROM entry name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowTemplateEntry {
    pub(crate) path: String,
    pub(crate) reference: String,
    pub(crate) rom_entry: String,
}

impl RowTemplateEntry {
    /// Associates a row template reference with its compiled entry.
    pub const fn new(path: String, reference: String, rom_entry: String) -> Self {
        Self {
            path,
            reference,
            rom_entry,
        }
    }

    /// Declaring source module path in the package filesystem.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Authored string literal passed to `row_template`.
    pub fn reference(&self) -> &str {
        &self.reference
    }

    /// Canonical entry name emitted in section `0x0B`.
    pub fn rom_entry(&self) -> &str {
        &self.rom_entry
    }
}

/// The authored location of an App template's retained node record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct NodeSource {
    /// One-based physical line and Unicode scalar column of the span start.
    pub position: (u32, u32),
    /// Authored component declaration name, before ROM name qualification.
    pub component: String,
    /// Declared handle, without the leading ampersand.
    pub handle: Option<String>,
    /// Template owner ID in section `0x0B`.
    pub owner: u16,
    /// Preorder record index within the owner.
    pub record: u32,
    /// Source module path in the package filesystem.
    pub path: String,
    /// Inclusive start and exclusive end byte offsets in the authored module.
    pub span: (u32, u32),
}

/// Source declaration behind one emitted template, skin, keyframe, or override.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedSource {
    pub(crate) path: String,
    pub(crate) span: (u32, u32),
}

impl ProjectedSource {
    /// Locates a projected span in its source file.
    pub const fn new(path: String, span: (u32, u32)) -> Self {
        Self { path, span }
    }

    /// Normalized compiler input path.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Inclusive start and exclusive end byte offsets of the checked declaration.
    pub const fn span(&self) -> (u32, u32) {
        self.span
    }
}

/// Source-side names indexed by the App's ABI v1 type and action identifiers.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HostTypes {
    /// Nominal types keyed by their relocated bundle-local type ID.
    pub nominal: std::collections::BTreeMap<u16, HostType>,
    /// Payload-carrying actions keyed by their canonical host name.
    pub actions: std::collections::BTreeMap<String, u16>,
}

/// The names and member types associated with one ABI v1 nominal type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostType {
    pub(crate) kind: fret_loader::NominalTypeKind,
    pub(crate) name: String,
    pub(crate) members: Vec<(String, Option<u16>)>,
}

impl HostType {
    /// Records the ABI members of a nominal type in declaration order.
    pub const fn new(
        kind: fret_loader::NominalTypeKind,
        name: String,
        members: Vec<(String, Option<u16>)>,
    ) -> Self {
        Self {
            kind,
            name,
            members,
        }
    }

    /// ABI v1 nominal kind.
    pub const fn kind(&self) -> fret_loader::NominalTypeKind {
        self.kind
    }

    /// The nominal name, empty for structural types.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Fields or variants in ABI order. A unit variant has no payload type.
    pub fn members(&self) -> &[(String, Option<u16>)] {
        &self.members
    }
}

/// Compiles one self-contained app module using a virtual manifest and no host I/O.
/// Use compile_package with a PackageFs for imports or external resources.
#[must_use]
pub fn compile_single_source(
    entry_path: &str,
    source: &str,
    opts: &CompileOptions,
) -> CompileOutput {
    let mut fs = MemoryPackageFs::new();
    let Some(entry) = manifest::normalize_lexical_relative_path("", entry_path)
        .filter(|path| manifest::valid_path(entry_path) && path.ends_with(".fret"))
    else {
        return CompileOutput {
            diagnostics: vec![CompilerDiagnostic::error(
                "E604",
                entry_path,
                None,
                "invalid entry path: expected a contained relative .fret path using forward slashes",
            )],
            ..CompileOutput::default()
        };
    };
    fs.insert_text(
        MANIFEST_FILENAME,
        format!(
            "[package]\nname='standalone'\nversion='0.1.0'\nrole='app'\nentry={}\n",
            toml::Value::String(entry.clone())
        ),
    );
    fs.insert_text(entry, source);
    compile_package(&fs, "", None, opts)
}

/// Compiles `package_root/fret.toml` and its source closure using host-supplied reads.
/// Libraries participate in static linking and can be checked independently.
#[must_use]
pub fn compile_package(
    fs: &dyn PackageFs,
    package_root: &str,
    workspace: Option<&WorkspaceManifest>,
    opts: &CompileOptions,
) -> CompileOutput {
    compile_package_inner(fs, package_root, workspace, opts, None, &[], false)
}

/// Links an independent package against an immutable library snapshot.
#[must_use]
pub fn compile_package_with_libraries(
    fs: &dyn PackageFs,
    package_root: &str,
    workspace: Option<&WorkspaceManifest>,
    opts: &CompileOptions,
    libraries: &SharedCompiledLibraries,
) -> CompileOutput {
    libraries
        .worker()
        .compile_package_output(fs, package_root, workspace, opts, None, &[], false)
}

/// Compiles a package and retains component slot and part contracts for authoring tools.
#[must_use]
pub fn compile_package_with_contracts(
    fs: &dyn PackageFs,
    package_root: &str,
    workspace: Option<&WorkspaceManifest>,
    opts: &CompileOptions,
) -> CompileOutput {
    compile_package_inner(fs, package_root, workspace, opts, None, &[], true)
}

/// Compiles with source contracts and the runtime host's catalog and tag registrations.
#[must_use]
pub fn compile_package_with_host_contracts(
    fs: &dyn PackageFs,
    package_root: &str,
    workspace: Option<&WorkspaceManifest>,
    opts: &CompileOptions,
    catalog: Option<&catalog::ControlCatalog>,
    host_tags: &[&str],
) -> CompileOutput {
    compile_package_inner(fs, package_root, workspace, opts, catalog, host_tags, true)
}

/// Compiles a package with a parsed catalog supplied by the host in place of
/// the root package's `[controls].catalog` file.
#[must_use]
pub fn compile_package_with_catalog(
    fs: &dyn PackageFs,
    package_root: &str,
    workspace: Option<&WorkspaceManifest>,
    opts: &CompileOptions,
    catalog: &catalog::ControlCatalog,
) -> CompileOutput {
    compile_package_inner(fs, package_root, workspace, opts, Some(catalog), &[], false)
}

/// Compiles a package with the exact custom tag names supplied by its runtime host.
#[must_use]
pub fn compile_package_with_host_tags(
    fs: &dyn PackageFs,
    package_root: &str,
    workspace: Option<&WorkspaceManifest>,
    opts: &CompileOptions,
    host_tags: &[&str],
) -> CompileOutput {
    compile_package_inner(fs, package_root, workspace, opts, None, host_tags, false)
}

fn compile_package_inner(
    fs: &dyn PackageFs,
    package_root: &str,
    workspace: Option<&WorkspaceManifest>,
    opts: &CompileOptions,
    catalog: Option<&catalog::ControlCatalog>,
    host_tags: &[&str],
    collect_contracts: bool,
) -> CompileOutput {
    query::QueryDb::new(65_536).compile_package_output(
        fs,
        package_root,
        workspace,
        opts,
        catalog,
        host_tags,
        collect_contracts,
    )
}

fn manifest_path(package: &str) -> String {
    if package.is_empty() {
        MANIFEST_FILENAME.to_owned()
    } else {
        format!("{package}/{MANIFEST_FILENAME}")
    }
}

#[cfg(test)]
thread_local! {
    static MAX_PROOF_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static RESOURCE_ASSET_HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn shared_ttc_path_hashes_payload_only_once_while_preserving_content_dedup() {
    let minimal_sfnt = |units: u16, ascender: i16| -> Vec<u8> {
        let mut bytes = Vec::with_capacity(136);
        bytes.extend_from_slice(b"\0\x01\0\0\0\x02\0\x20\0\x01\0\0");
        bytes.extend_from_slice(b"head");
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.extend_from_slice(&44u32.to_be_bytes());
        bytes.extend_from_slice(&54u32.to_be_bytes());
        bytes.extend_from_slice(b"hhea");
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.extend_from_slice(&100u32.to_be_bytes());
        bytes.extend_from_slice(&36u32.to_be_bytes());
        bytes.extend_from_slice(&[0u8; 18]);
        bytes.extend_from_slice(&units.to_be_bytes());
        bytes.extend_from_slice(&[0u8; 36]);
        bytes.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        bytes.extend_from_slice(&ascender.to_be_bytes());
        bytes.extend_from_slice(&(-200i16).to_be_bytes());
        bytes.extend_from_slice(&[0u8; 28]);
        bytes
    };
    let faces = [(1_000u16, 800i16), (1_000, 850), (1_000, 900), (1_000, 950)];
    let header_len = 12 + faces.len() * 4;
    let payload_base = (header_len + faces.len() * (12 + 32) + 3) & !3;
    let mut ttc = Vec::new();
    ttc.extend_from_slice(b"ttcf");
    ttc.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    ttc.extend_from_slice(&(faces.len() as u32).to_be_bytes());
    for i in 0..faces.len() {
        ttc.extend_from_slice(&((header_len + i * (12 + 32)) as u32).to_be_bytes());
    }
    let mut payloads = Vec::new();
    for (units, ascender) in faces {
        let sfnt = minimal_sfnt(units, ascender);
        let head_off = (payload_base + payloads.len()) as u32;
        payloads.extend_from_slice(&sfnt[44..100]);
        let hhea_off = (payload_base + payloads.len()) as u32;
        payloads.extend_from_slice(&sfnt[100..136]);
        ttc.extend_from_slice(b"\0\x01\0\0\0\x02\0\x20\0\x01\0\0");
        ttc.extend_from_slice(b"head");
        ttc.extend_from_slice(&0u32.to_be_bytes());
        ttc.extend_from_slice(&head_off.to_be_bytes());
        ttc.extend_from_slice(&54u32.to_be_bytes());
        ttc.extend_from_slice(b"hhea");
        ttc.extend_from_slice(&0u32.to_be_bytes());
        ttc.extend_from_slice(&hhea_off.to_be_bytes());
        ttc.extend_from_slice(&36u32.to_be_bytes());
    }
    ttc.resize(payload_base, 0);
    ttc.extend_from_slice(&payloads);

    // Referencing the same `.ttc` path across 4 families / 5 face entries hashes bytes ONCE.
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "app/fret.toml",
        r#"
[package]
name = "app"
version = "1.0.0"
role = "app"
entry = "main.fret"

[fonts.families]
"F0" = { files = [{ path = "fonts/cjk.ttc", face_index = 0 }], fallback = ["F1"] }
"F1" = { files = [{ path = "fonts/cjk.ttc", face_index = 1 }], fallback = ["F2"] }
"F2" = { files = [{ path = "fonts/cjk.ttc", face_index = 2 }], fallback = ["F3"] }
"F3" = { files = [{ path = "fonts/cjk.ttc", face_index = 3 }, { path = "fonts/cjk.ttc", face_index = 0 }], fallback = ["F0"] }
"#,
    );
    fs.insert_text(
        "app/main.fret",
        "@fret(1)\nexport component App() { col { text(\"0\", font_family: \"F0\"); text(\"1\", font_family: \"F1\"); text(\"2\", font_family: \"F2\"); text(\"3\", font_family: \"F3\") } }\n",
    );
    fs.insert_bytes("app/fonts/cjk.ttc", ttc.clone());

    RESOURCE_ASSET_HASHES.with(|c| c.set(0));
    let out = compile_package(&fs, "app", None, &CompileOptions::default());
    assert!(out.fretb.is_some(), "{:#?}", out.diagnostics);
    assert_eq!(
        RESOURCE_ASSET_HASHES.with(|c| c.get()),
        1,
        "shared .ttc path must be hashed exactly once across all face references"
    );

    // Two distinct paths with identical `.ttc` bytes still deduplicate to 1 Asset via digest.
    fs.insert_text(
        "app/fret.toml",
        r#"
[package]
name = "app"
version = "1.0.0"
role = "app"
entry = "main.fret"

[fonts.families]
"F0" = { files = [{ path = "fonts/cjk-a.ttc", face_index = 0 }], fallback = ["F1"] }
"F1" = { files = [{ path = "fonts/cjk-b.ttc", face_index = 1 }], fallback = ["F0"] }
"#,
    );
    fs.insert_text(
        "app/main.fret",
        "@fret(1)\nexport component App() { col { text(\"0\", font_family: \"F0\"); text(\"1\", font_family: \"F1\") } }\n",
    );
    fs.insert_bytes("app/fonts/cjk-a.ttc", ttc.clone());
    fs.insert_bytes("app/fonts/cjk-b.ttc", ttc);

    RESOURCE_ASSET_HASHES.with(|c| c.set(0));
    let dup_out = compile_package(&fs, "app", None, &CompileOptions::default());
    let bytes = dup_out.fretb.expect("compiled bundle");
    assert_eq!(RESOURCE_ASSET_HASHES.with(|c| c.get()), 2);
    let (_, entries) = fret_loader::verify_fretb_envelope(
        &bytes,
        None,
        &fret_loader::MountProfile::default(),
        crate::blake3_128_domain,
        |_, _| false,
    )
    .expect("verified bundle");
    let asset_entry = entries
        .into_iter()
        .flatten()
        .find(|e| e.kind == fret_loader::SectionKind::AssetAndFontTable)
        .expect("AssetAndFontTable present");
    assert_eq!(
        asset_entry.elem_count, 1,
        "identical bytes across distinct paths must still deduplicate to 1 asset"
    );
}

#[test]
fn diamond_function_proof_visits_each_substitution_once() {
    use crate::{MemoryPackageFs, compile_package};
    let mut source = String::from("@fret(1)\nfn f0(x: Length) -> Length = x\n");
    for i in 1..=24 {
        let prev = i - 1;
        source.push_str(&format!(
            "fn f{i}(x: Length) -> Length = f{prev}(x) + f{prev}(x)\n"
        ));
    }
    source.push_str("extern readonly scale: Number = \"scale\"\nexport component Main() { let result = f24(1dp) / 1dp; let dynamic = f24(scale * 1dp) / 1dp; row }");
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname='ui'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n",
    );
    fs.insert_text("main.fret", source);
    MAX_PROOF_VISITS.set(0);
    let output = compile_package(&fs, "", None, &Default::default());
    assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
    assert!(
        (24..=150).contains(&MAX_PROOF_VISITS.get()),
        "{}",
        MAX_PROOF_VISITS.get()
    );
}

#[cfg(test)]
mod controller_tests {
    use super::*;

    fn compile(source: &str) -> CompileOutput {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "fret.toml",
            "[package]\nname = 'controls'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n",
        );
        fs.insert_text("main.fret", source);
        compile_package(&fs, "", None, &CompileOptions::default())
    }

    #[test]
    fn vertical_text_and_transform_record_domains() {
        let source = r#"@fret(1)
export component Main() {
    text("Title", writing_mode: .vertical_rl, text_orientation: .upright,
        transform: { skew_x: -12deg, skew_y: 0.1rad, rotate_x: 0.25turn, rotate_y: 15deg, perspective: 600dp })
}"#;
        let output = compile(source);
        assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
        for (valid, invalid) in [
            (".vertical_rl", ".vertical_lr"),
            (".upright", ".sideways"),
            ("600dp", "50%"),
            ("15deg", "15dp"),
            ("-12deg", "12px"),
        ] {
            let rejected = compile(&source.replace(valid, invalid));
            assert!(rejected.fretb.is_none(), "accepted {invalid}");
        }
    }

    #[test]
    fn controller_prelude_params_require_nominal_values() {
        let source = r#"@fret(1)
component Panel(edge: AnchorSide, alignment: AnchorAlign, pos: Placement, axis: Orientation, space: Length, label: String) {
    col {
        popover(side: edge, align: alignment, placement_gap: space, placement_margin: 0.5rem) { row @wire(headless::Popover::Content) }
        tooltip(side: .top, align: .start, placement: .bottom_start, placement_gap: 8dp) { row @wire(headless::Tooltip::Trigger) }
        menu(placement: pos, side: edge == .right ? .start : .end, placement_gap: 12px) { row @wire(headless::Menu::Content) }
        menu(arg: $env.color_scheme == "light") { row @wire(headless::Menu::Content) }
        tabs(orientation: axis) { row @wire(headless::Tabs::Tab) }
        split_pane(orientation: .vertical, min_first: 8dp, max_first: 120px, min_second: 1rem, max_second: 90dp, reset_size: space) {
            row @wire(headless::SplitPane::First)
            row @wire(headless::SplitPane::Handle)
            row @wire(headless::SplitPane::Second)
        }
        popover(side: .left, align: .end, placement_gap: 4.5) { row @wire(headless::Popover::Content) }
        tabs(orientation: axis == .horizontal ? .horizontal : .vertical) { row @wire(headless::Tabs::Tab) }
        toast_viewport(peek_size: space, swipe_threshold: 10dp) { row @wire(headless::ToastViewport::Item) }
        carousel(swipe_threshold: 0.5rem)
        command_palette(placement_inset: 4, results_height: 12px) {
            row @wire(headless::CommandPalette::Content)
            text_input(placeholder: label) @wire(headless::CommandPalette::Input)
        }
        scroll_bar(content_size: 48dp, viewport_size: 20px, min_thumb_length: space) {
            row @wire(headless::ScrollBar::Track)
            row @wire(headless::ScrollBar::Thumb)
        }
    }
}
export component Main() {
    Panel(edge: .right, alignment: .center, pos: .end_bottom, axis: .horizontal, space: 8dp, label: "left")
}
"#;
        let output = compile(source);
        assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
        for (valid, invalid) in [
            ("side: edge,", "side: label,"),
            ("align: .end", r#"align: "end""#),
            ("orientation: axis)", r#"orientation: "horizontal")"#),
        ] {
            let rejected = compile(&source.replace(valid, invalid));
            assert!(
                rejected.fretb.is_none() && rejected.diagnostics.iter().any(|d| d.code == "E205"),
                "{invalid} {:#?}",
                rejected.diagnostics
            );
        }
    }

    #[test]
    fn controller_domains_reject_cross_enum_and_non_length_values() {
        for expr in [
            "popover(side: axis)",
            "tabs(orientation: .top)",
            "menu(placement: .diagonal)",
            "tooltip(align: \"left\")",
            "carousel(swipe_threshold: 8ms)",
            "split_pane(reset_ratio: 12px)",
            "text($env.color_scheme ?? \"dark\")",
        ] {
            let output = compile(&format!(
                "@fret(1)\nexport component Main(axis: Orientation = .vertical) {{ {expr} }}"
            ));
            assert!(
                output.fretb.is_none()
                    && output
                        .diagnostics
                        .iter()
                        .any(|d| d.severity == Severity::Error),
                "{expr}: {:#?}",
                output.diagnostics
            );
        }
    }
}
