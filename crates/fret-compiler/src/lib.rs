//! Hostless `@fret(1)` package manifest, Cargo-style lint engine, canonical pure-Rust
//! BLAKE3 hashing, and `.fretb` / `.fretpak` compilation frontend.
#![forbid(unsafe_code)]
#![warn(missing_docs, missing_debug_implementations)]

mod cache;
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

pub use cache::{CacheStats, CompiledPackageCache};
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
    ControlsSpec, CursorAssetSpec, DependencySpec, FontFamilySpec, I18nSpec, LOCKFILE_FILENAME,
    MANIFEST_FILENAME, ManifestUsageReport, MemoryPackageFs, ModTargetSpec, PackageFs,
    PackageManifest, PackageRole, SemVer, SemVerRange, WorkspaceManifest, discover_package_root,
    lint_manifest, lint_workspace_unused_dependencies, normalize_contained_path, parse_manifest,
    parse_semver, parse_target_version_range,
};
pub use material::{
    MaterialAbi, MaterialShaderParam, MaterialShaderParamType, MaterialShaderRef,
    MaterialShaderSite,
};
pub use public_interface::{
    ForwardedRoot, HostBusMember, HostBusNamespaces, PublicEntryInterface, PublicInterfaceModel,
    PublicType, PublicTypeGraph,
};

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
    use fret_syntax::DiagnosticCode;
    let diags = module_syntax_diagnostics(&parsed)
        .into_iter()
        .map(|diagnostic| {
            let (code, message, range) = match diagnostic {
                ModuleSyntaxDiagnostic::Fill { error, range } => {
                    (error.code(), error.message(), range)
                }
                ModuleSyntaxDiagnostic::Parser(d) => (
                    if d.code == DiagnosticCode::UnsupportedGrammarRevision {
                        "E102"
                    } else {
                        d.spec_code().unwrap_or("E101")
                    },
                    d.message.as_str(),
                    d.range,
                ),
            };
            CompilerDiagnostic::error(code, path, Some((range.start, range.end)), message)
        })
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
    },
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
    let mut binders = BTreeSet::new();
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
                range,
            });
            continue;
        }
        let mut fields = BTreeSet::new();
        let mut locals = BTreeSet::new();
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
                    range,
                });
            }
            let duplicate_binder = binder
                .as_ref()
                .filter(|token| token.text() != "_")
                .filter(|token| !locals.insert(token.text().to_owned()));
            if let Some(field) = field.filter(|token| !fields.insert(token.text().to_owned())) {
                if let Some(binder) = duplicate_binder {
                    binders.insert(binder.range().start);
                }
                diagnostics.push(ModuleSyntaxDiagnostic::Fill {
                    error: F::DuplicateField,
                    range: field.range(),
                });
            } else if let Some(binder) = duplicate_binder {
                let range = binder.range();
                binders.insert(range.start);
                diagnostics.push(ModuleSyntaxDiagnostic::Fill {
                    error: F::DuplicateBinder,
                    range,
                });
            }
        }
    }
    diagnostics.extend(
        parsed
            .diagnostics()
            .iter()
            .filter(|diagnostic| {
                let start = &diagnostic.range.start;
                !match diagnostic.code {
                    D::InvalidIdentifier => empty.contains(start),
                    D::UnexpectedToken => {
                        mixed.contains(start) && diagnostic.message == F::MixedBinders.message()
                    }
                    D::DuplicateBinding => binders.contains(start),
                    _ => false,
                }
            })
            .map(ModuleSyntaxDiagnostic::Parser),
    );
    diagnostics.sort_by_key(|diagnostic| match diagnostic {
        ModuleSyntaxDiagnostic::Fill { range, .. } => range.start,
        ModuleSyntaxDiagnostic::Parser(diagnostic) => diagnostic.range.start,
    });
    diagnostics
}

mod component_contracts;
mod emit;
mod linker;
mod model;
pub mod semver_check;
mod typecheck;

pub use component_contracts::{
    ComponentContract, ComponentContracts, SlotCardinality, SlotContract, SlotField,
};
pub use fret_loader::schema::CONTROLLER_KEYWORDS;
pub use model::Taint;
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
        AnchorSizeKeyword, AuthoringSchema, CONTROLLER_KEYWORDS, ContainerAxisKeyword,
        DirectiveArgument, DirectiveSchema, DirectiveTarget, PRELUDE_ENUMS, QueryField, QueryRoot,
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
}

impl CompileOptions {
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
}

impl Default for CompileOptions {
    fn default() -> Self {
        Self {
            mount_profile: fret_loader::MountProfile::default(),
            pack_mod: true,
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
    /// Expression DAG index in the compiled bundle.
    pub dag: u32,
    /// Normalized compiler input path of the source module.
    pub path: String,
    /// Inclusive start and exclusive end byte offsets.
    pub span: (u32, u32),
}

/// Linker provenance for a source module, keyed by its normalized compiler input path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceModuleLink {
    /// The owning package's declared identity.
    pub package: String,
    /// Normalized compiler input path of the owning package directory.
    pub package_root: String,
    /// Authored import specifiers and the normalized compiler paths they resolve to.
    pub imports: std::collections::BTreeMap<String, String>,
}

/// Directory identities resolved by the package linker, available before source linking.
#[derive(Debug, Default)]
pub struct PackageResolution {
    /// Package manifests loaded by the linker, keyed by normalized directory.
    pub manifests: std::collections::BTreeMap<String, PackageManifest>,
    /// Dependency names and their selected directories, keyed by the importing directory.
    /// Includes explicit targets whose manifests could not be loaded.
    pub dependencies:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
}

/// Resolves packages for source tools without loading or validating their modules.
#[must_use]
pub fn resolve_packages(fs: &dyn PackageFs, package_root: &str) -> PackageResolution {
    linker::resolve_packages(fs, package_root)
}

/// A lexically resolved `row_template` reference from an authored module to a ROM entry name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowTemplateEntry {
    /// Declaring source module path in the package filesystem.
    pub path: String,
    /// Authored string literal passed to `row_template`.
    pub reference: String,
    /// Canonical entry name emitted in section `0x0B`.
    pub rom_entry: String,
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
    /// Normalized compiler input path.
    pub path: String,
    /// Inclusive start and exclusive end byte offsets of the checked declaration.
    pub span: (u32, u32),
}

/// Source-side names indexed by the App's ABI v1 type and action identifiers.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HostTypes {
    /// Nominal types keyed by their relocated bundle-local type ID.
    pub nominal: std::collections::BTreeMap<u16, HostType>,
    /// Payload-carrying actions keyed by their canonical host name.
    pub actions: std::collections::BTreeMap<String, u16>,
}

/// The names and member types associated with one ABI v1 nominal type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostType {
    /// ABI v1 nominal kind.
    pub kind: fret_loader::NominalTypeKind,
    /// The nominal name, empty for structural types.
    pub name: String,
    /// Fields or variants in ABI order. A unit variant has no payload type.
    pub members: Vec<(String, Option<u16>)>,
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
    compile_package_inner(
        fs,
        package_root,
        workspace,
        opts,
        None,
        &[],
        false,
        CompiledPackageCache::shared_default(),
    )
}

/// Compiles `package_root/fret.toml` using an explicit host-owned [`CompiledPackageCache`]
/// for deterministic CST parse reuse and verified dependency library lint reuse.
#[must_use]
pub fn compile_package_with_cache(
    fs: &dyn PackageFs,
    package_root: &str,
    workspace: Option<&WorkspaceManifest>,
    opts: &CompileOptions,
    cache: &CompiledPackageCache,
) -> CompileOutput {
    compile_package_inner(fs, package_root, workspace, opts, None, &[], false, cache)
}

/// Compiles a package and retains component slot and part contracts for authoring tools.
#[must_use]
pub fn compile_package_with_contracts(
    fs: &dyn PackageFs,
    package_root: &str,
    workspace: Option<&WorkspaceManifest>,
    opts: &CompileOptions,
) -> CompileOutput {
    compile_package_inner(
        fs,
        package_root,
        workspace,
        opts,
        None,
        &[],
        true,
        CompiledPackageCache::shared_default(),
    )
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
    compile_package_inner(
        fs,
        package_root,
        workspace,
        opts,
        catalog,
        host_tags,
        true,
        CompiledPackageCache::shared_default(),
    )
}

/// Compiles with source contracts, host registrations, and an explicit [`CompiledPackageCache`].
#[must_use]
pub fn compile_package_with_host_contracts_and_cache(
    fs: &dyn PackageFs,
    package_root: &str,
    workspace: Option<&WorkspaceManifest>,
    opts: &CompileOptions,
    catalog: Option<&catalog::ControlCatalog>,
    host_tags: &[&str],
    cache: &CompiledPackageCache,
) -> CompileOutput {
    compile_package_inner(
        fs,
        package_root,
        workspace,
        opts,
        catalog,
        host_tags,
        true,
        cache,
    )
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
    compile_package_inner(
        fs,
        package_root,
        workspace,
        opts,
        Some(catalog),
        &[],
        false,
        CompiledPackageCache::shared_default(),
    )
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
    compile_package_inner(
        fs,
        package_root,
        workspace,
        opts,
        None,
        host_tags,
        false,
        CompiledPackageCache::shared_default(),
    )
}

#[allow(clippy::too_many_arguments)]
fn compile_package_inner(
    fs: &dyn PackageFs,
    package_root: &str,
    workspace: Option<&WorkspaceManifest>,
    opts: &CompileOptions,
    catalog: Option<&catalog::ControlCatalog>,
    host_tags: &[&str],
    collect_contracts: bool,
    cache: &CompiledPackageCache,
) -> CompileOutput {
    let linked = linker::link_with_cache(fs, package_root, workspace, cache);
    let mut output = CompileOutput {
        diagnostics: linked.diagnostics,
        ..CompileOutput::default()
    };
    let Some(program) = linked.program else {
        return output;
    };
    let Some(root) = program.packages.get(program.root) else {
        return output;
    };
    output.usage = root.usage.clone();
    output.lints = root.manifest.lints.clone();
    if collect_contracts {
        output.source_links = program.source_links();
    }
    let (catalogs, diagnostics) = catalog::PackageCatalogs::load(fs, &program, catalog, host_tags);
    output.diagnostics.extend(diagnostics);
    let mut checked = typecheck::check(
        fs,
        &program,
        program.emission_modules().to_vec(),
        typecheck::CheckConfig {
            role: root.manifest.role,
            profile: &opts.mount_profile,
            catalogs: &catalogs,
            collect_contracts,
            cache,
        },
    );
    output.diagnostics.extend(checked.diagnostics);
    if let Some(usage) = checked.usage.get(program.root) {
        output.usage = usage.clone();
    }
    for (index, (package, usage)) in program.packages.iter().zip(&checked.usage).enumerate() {
        let path = manifest_path(&package.root);
        if package.manifest.role != PackageRole::App || root.manifest.role != PackageRole::Mod {
            // An omitted host subpath or partially imported dependency library can reference
            // package-wide asset globs or i18n keys.
            let is_dependency_library =
                index != program.root && package.manifest.role == PackageRole::Library;
            let partial_app_library = is_dependency_library
                && root.manifest.role == PackageRole::App
                && program.modules.iter().enumerate().any(|(id, module)| {
                    module.package == index && !program.emission_modules().contains(&id)
                });
            let check_unused_asset_globs =
                !program.partial_host_libraries.contains(&index) && !partial_app_library;
            output.diagnostics.extend(
                lint_manifest(&package.manifest, usage, &path)
                    .into_iter()
                    .filter(|d| {
                        (check_unused_asset_globs || d.code != "unused_asset_glob")
                            && (!is_dependency_library || d.code != "unused_i18n_key")
                    }),
            );
        }
    }
    if output
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        return output;
    }
    if root.manifest.role != PackageRole::Library {
        output.diagnostics.extend(typecheck::projection::project(
            &program,
            &mut checked.checked,
            root.manifest.role,
            &opts.mount_profile,
        ));
        if output
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
        {
            return output;
        }
    }
    let Some((font_bytes, texture_bytes)) = checked.checked.resources.atlas_bytes() else {
        output.diagnostics.push(CompilerDiagnostic::error(
            "W603",
            manifest_path(&root.root),
            None,
            "decoded assets exceed the ABI atlas byte limit",
        ));
        return output;
    };
    checked.checked.admission.font_atlas_bytes = font_bytes;
    checked.checked.admission.texture_atlas_bytes = texture_bytes;
    output.component_contracts = checked.component_contracts;
    output.public_interface = checked.public_interface;
    output.asset_paths = checked.checked.resources.asset_paths(&program);
    output.material_shaders = std::mem::take(&mut checked.checked.material_shaders)
        .into_values()
        .collect();
    if root.manifest.role == PackageRole::Library {
        output.library_api_snapshot = output
            .public_interface
            .as_ref()
            .map(PublicInterfaceModel::library_snapshot);
        return output;
    }
    match emit::encode(
        &program,
        checked.checked,
        output.public_interface.as_ref(),
        &root.manifest,
        opts,
    ) {
        Ok(artifacts) => {
            if !artifacts.mod_near_quota.is_empty() {
                output.diagnostics.extend(CompilerDiagnostic::from_lint(
                    &root.manifest.lints,
                    "mod_quota_near_default_profile",
                    manifest_path(&root.root),
                    None,
                    format!(
                        "Mod exceeds 80% of the default limits for {}",
                        artifacts.mod_near_quota.join(", ")
                    ),
                ));
            }
            if output
                .diagnostics
                .iter()
                .all(|d| d.severity != Severity::Error)
            {
                output.fretb = Some(artifacts.fretb);
                output.fretpak = artifacts.fretpak;
                output.abi_snapshot = artifacts.snapshot;
                output.host_types = artifacts.host_types;
                output.node_sources = artifacts.node_sources;
                output.global_sources = artifacts.global_sources;
                output.projected_sources = artifacts.projected_sources;
                output.emit_sources = artifacts.emit_sources;
                output.row_templates = artifacts.row_templates;
                output.internal_row_entries = artifacts.internal_row_entries;
                output.icon_assets = artifacts.icon_assets;
            }
        }
        Err(emit::EncodeError::Load(error)) => output.diagnostics.push(CompilerDiagnostic::error(
            error.diagnostic_code(),
            manifest_path(&root.root),
            None,
            format!("failed to encode ABI v1 bundle: {error}"),
        )),
        Err(emit::EncodeError::AtlasReference(path)) => {
            output.diagnostics.push(CompilerDiagnostic::error(
                "E606",
                manifest_path(&root.root),
                None,
                format!("packing atlas sprite `{path}` requires a standalone encoded image"),
            ))
        }
    }
    output
}

fn manifest_path(package: &str) -> String {
    if package.is_empty() {
        MANIFEST_FILENAME.to_owned()
    } else {
        format!("{package}/{MANIFEST_FILENAME}")
    }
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
    fn controller_prelude_params_and_legacy_inputs_coexist() {
        let source = r#"@fret(1)
component Panel(edge: AnchorSide, alignment: AnchorAlign, pos: Placement, axis: Orientation, space: Length, legacy: String) {
    col {
        popover(side: edge, align: alignment, placement_gap: space, placement_margin: 0.5rem)
        tooltip(side: .top, align: .start, placement: .bottom_start, placement_gap: 8dp)
        menu(placement: pos, side: edge == .right ? .start : .end, placement_gap: 12px)
        menu(arg: $env.color_scheme == "light")
        tabs(orientation: axis)
        split_pane(orientation: .vertical, min_first: 8dp, max_first: 120px, min_second: 1rem, max_second: 90dp, reset_size: space)
        popover(side: legacy, align: "end", placement_gap: 4.5)
        tabs(orientation: axis == .horizontal ? "horizontal" : "vertical")
        toast_viewport(peek_size: space, swipe_threshold: 10dp)
        carousel(swipe_threshold: 0.5rem)
        command_palette(placement_inset: 4, results_height: 12px)
        scroll_bar(content_size: 48dp, viewport_size: 20px, min_thumb_length: space)
    }
}
export component Main() {
    Panel(edge: .right, alignment: .center, pos: .end_bottom, axis: .horizontal, space: 8dp, legacy: "left")
}
"#;
        let output = compile(source);
        assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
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
