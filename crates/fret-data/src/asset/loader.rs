mod package_fs;

use std::{cell::RefCell, fmt, sync::Arc};

use fret_compiler::CompileOptions;
use fret_syntax::ParseLimits;
use rustc_hash::FxHashMap;

use super::{
    AssetDirectory, AssetDiscovery, AssetProvider, AssetStatus, AssetUri, AssetWatches,
    LoadOutcome, PackageRoots,
};
use crate::SandboxPolicy;
use crate::blueprint::{
    BlueprintError, SourceSpan, SourceStore, UiBlueprint, invalid,
    source_compile::finish_compilation,
};
use crate::expr::LocalizationProfile;
use crate::patch::CustomTagSpec;
use crate::sandbox::intersect_parse_limits;

use package_fs::{
    MANIFEST_FILENAME, PackageMode, ProviderPackage, ProviderReads, manifest_case_error,
};

/// How a provider-backed source load selects its compilation root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AssetLoadMode {
    /// Search for a real App manifest within the source's logical scope. The manifest selects
    /// the entry and supplies dependencies, exports, catalogs, and resources. A provider without
    /// discovery, or authoritative absence throughout the search, permits a standalone document.
    /// Once a live mount adopts a manifest, it keeps that package until document mode is selected.
    #[default]
    Discover,
    /// Compile the supplied document and its relative imports with a synthetic App manifest.
    /// Use this for standalone drafts and explicit previews of library sources.
    Document,
}

/// Reusable options for loading a source graph and its subsequent revisions.
#[derive(Clone, Default)]
pub struct AssetLoaderConfig {
    limits: ParseLimits,
    custom_tags: Arc<[CustomTagSpec]>,
    localization: Option<Arc<FxHashMap<AssetUri, Arc<LocalizationProfile>>>>,
    strict_catalogs: bool,
    mode: AssetLoadMode,
    discovery_ceiling: Option<AssetDirectory>,
    compile_options: Option<Arc<CompileOptions>>,
}

impl AssetLoaderConfig {
    /// Uses the same compiler policy for this graph and its reloads. Source
    /// loading consumes the verified bundle and never needs a Mod archive.
    pub fn with_compile_options(mut self, options: CompileOptions) -> Self {
        self.compile_options = Some(Arc::new(options.with_pack_mod(false)));
        self
    }

    /// Selects package discovery or deliberate standalone document loading.
    pub fn with_load_mode(mut self, mode: AssetLoadMode) -> Self {
        self.mode = mode;
        self
    }

    /// Narrows discovery and workspace reads to an ancestor of the requested source.
    /// The default ceiling is the source's logical workspace, package, or scheme root.
    /// Explicitly mapped dependencies remain subject to the provider and sandbox policies.
    pub fn with_discovery_ceiling(mut self, directory: AssetDirectory) -> Self {
        self.discovery_ceiling = Some(directory);
        self
    }

    /// Sets the source parser limits for each physical document, including imports.
    pub fn with_parse_limits(mut self, limits: ParseLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Checks visible template names against the supplied registration catalog.
    pub fn with_custom_tags(mut self, custom_tags: &[CustomTagSpec]) -> Self {
        self.custom_tags = Arc::from(custom_tags);
        self
    }

    /// Applies a localization profile to every projection of the canonical source URI.
    pub fn with_module_localization(mut self, uri: AssetUri, profile: LocalizationProfile) -> Self {
        let profiles = self.localization.get_or_insert_with(Arc::default);
        Arc::make_mut(profiles).insert(uri, Arc::new(profile));
        self
    }

    /// Requires pinned catalog verification for every localization call in the loaded graph.
    pub fn with_strict_catalogs(mut self) -> Self {
        self.strict_catalogs = true;
        self
    }

    fn apply_localization(&self, blueprint: &mut UiBlueprint) {
        let strict = self.strict_catalogs.then(|| {
            Arc::new(LocalizationProfile {
                strict: true,
                ..LocalizationProfile::default()
            })
        });
        blueprint
            .localization
            .extend(blueprint.dependencies.iter().filter_map(|dep| {
                let profile = self
                    .localization
                    .as_ref()
                    .and_then(|profiles| profiles.get(&dep.uri));
                let profile = match profile {
                    Some(profile) if self.strict_catalogs && !profile.strict => {
                        Arc::new(LocalizationProfile {
                            strict: true,
                            ..profile.as_ref().clone()
                        })
                    }
                    Some(profile) => Arc::clone(profile),
                    None => Arc::clone(strict.as_ref()?),
                };
                Some((dep.file_id, profile))
            }));
    }
}

impl fmt::Debug for AssetLoaderConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AssetLoaderConfig")
            .field("parse_limits", &self.limits)
            .field("custom_tag_count", &self.custom_tags.len())
            .field(
                "localization_profile_count",
                &self
                    .localization
                    .as_ref()
                    .map_or(0, |profiles| profiles.len()),
            )
            .field("strict_catalogs", &self.strict_catalogs)
            .field("compile_options", &self.compile_options)
            .field("mode", &self.mode)
            .field("discovery_ceiling", &self.discovery_ceiling)
            .finish_non_exhaustive()
    }
}

/// Configures strict source loading against an injected asset provider and revision store.
pub struct AssetLoader<'a> {
    provider: &'a mut dyn AssetProvider,
    sources: &'a mut SourceStore,
    provenance: LoadProvenance,
}

impl<'a> AssetLoader<'a> {
    /// Creates a loader over an injected provider and source snapshot cache.
    pub fn new(provider: &'a mut dyn AssetProvider, sources: &'a mut SourceStore) -> Self {
        Self {
            provider,
            sources,
            provenance: LoadProvenance::default(),
        }
    }

    /// Sets reusable source options for this load and the resulting blueprint's reloads.
    pub fn with_config(mut self, config: AssetLoaderConfig) -> Self {
        self.provenance.config = config;
        self
    }

    /// Sets the source parser limits for each physical document, including imports.
    pub fn with_parse_limits(mut self, limits: ParseLimits) -> Self {
        self.provenance.config = self.provenance.config.with_parse_limits(limits);
        self
    }

    /// Checks visible template names against the supplied registration catalog.
    pub fn with_custom_tags(mut self, custom_tags: &[CustomTagSpec]) -> Self {
        self.provenance.config = self.provenance.config.with_custom_tags(custom_tags);
        self
    }

    /// Applies a localization profile to every projection of the canonical source URI.
    pub fn with_module_localization(mut self, uri: AssetUri, profile: LocalizationProfile) -> Self {
        self.provenance.config = self
            .provenance
            .config
            .with_module_localization(uri, profile);
        self
    }

    /// Requires pinned catalog verification for every localization call in the loaded graph.
    pub fn with_strict_catalogs(mut self) -> Self {
        self.provenance.config = self.provenance.config.with_strict_catalogs();
        self
    }

    /// Authorizes source URIs and intersects the loader's limits with the sandbox parser profile.
    pub fn with_policy(mut self, policy: &SandboxPolicy) -> Self {
        self.provenance.policy = Some(Arc::new(policy.clone()));
        self
    }

    /// Resolves the import graph from the entry URI in authored order.
    pub fn load(&mut self, uri: &AssetUri) -> Result<LoadOutcome, BlueprintError> {
        self.load_with_watches(uri, &mut AssetWatches::default())
    }

    /// Loads a source graph and replaces `watches` with inputs observed during this attempt,
    /// including directory membership and negative metadata probes on pending or failed loads.
    pub fn load_with_watches(
        &mut self,
        uri: &AssetUri,
        watches: &mut AssetWatches,
    ) -> Result<LoadOutcome, BlueprintError> {
        self.provenance
            .load(self.provider, uri, self.sources, None, watches)
    }
}

impl fmt::Debug for AssetLoader<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AssetLoader")
            .field("provenance", &self.provenance)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Default)]
pub(crate) struct LoadProvenance {
    pub(crate) config: AssetLoaderConfig,
    policy: Option<Arc<SandboxPolicy>>,
    manifest: Option<AssetUri>,
}

impl LoadProvenance {
    pub(crate) fn load(
        &self,
        provider: &mut dyn AssetProvider,
        uri: &AssetUri,
        sources: &mut SourceStore,
        mount_policy: Option<&SandboxPolicy>,
        watches: &mut AssetWatches,
    ) -> Result<LoadOutcome, BlueprintError> {
        let policies = SourcePolicies {
            initial: self.policy.as_deref(),
            mount: mount_policy,
        };
        let AssetLoaderConfig {
            limits,
            custom_tags,
            mode,
            discovery_ceiling,
            compile_options,
            localization: _,
            strict_catalogs: _,
        } = &self.config;
        let limits = policies.iter().fold(*limits, |limits, policy| {
            intersect_parse_limits(limits, policy.parse_limits())
        });
        let mut outcome = load(
            provider,
            uri,
            sources,
            LoadOptions {
                policies,
                limits,
                mode: *mode,
                manifest: self.manifest.as_ref(),
                ceiling: discovery_ceiling.as_ref(),
                custom_tags,
                compile_options: compile_options.as_deref(),
            },
            watches,
        )?;
        if let LoadOutcome::Ready(blueprint) = &mut outcome {
            for component in blueprint.declarations("component") {
                let name = component.name()?;
                if self.config.custom_tags.iter().any(|tag| tag.tag == name) {
                    return Err(blueprint.attach_error_source(invalid(
                        component.span,
                        format!("component `{name}` collides with a registered tag"),
                    )));
                }
            }
            self.config.apply_localization(blueprint);
            blueprint.load_config = Arc::new(Self {
                manifest: blueprint.package_manifest.clone(),
                ..self.clone()
            });
        }
        Ok(outcome)
    }
}

impl fmt::Debug for LoadProvenance {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LoadProvenance")
            .field("config", &self.config)
            .field("has_policy", &self.policy.is_some())
            .field("manifest", &self.manifest)
            .finish_non_exhaustive()
    }
}

impl PartialEq for LoadProvenance {
    fn eq(&self, _other: &Self) -> bool {
        // Authored blueprint equality compares the loaded content and projections.
        true
    }
}

#[derive(Clone, Copy, Default)]
struct SourcePolicies<'a> {
    initial: Option<&'a SandboxPolicy>,
    mount: Option<&'a SandboxPolicy>,
}

impl<'a> SourcePolicies<'a> {
    fn iter(self) -> impl Iterator<Item = &'a SandboxPolicy> {
        [self.initial, self.mount].into_iter().flatten()
    }

    fn check_asset(self, uri: &AssetUri, span: SourceSpan) -> Result<(), BlueprintError> {
        for policy in self.iter() {
            policy.check_asset(uri.as_str(), span)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct LoadOptions<'a> {
    policies: SourcePolicies<'a>,
    limits: ParseLimits,
    mode: AssetLoadMode,
    manifest: Option<&'a AssetUri>,
    ceiling: Option<&'a AssetDirectory>,
    custom_tags: &'a [CustomTagSpec],
    compile_options: Option<&'a CompileOptions>,
}

fn load(
    provider: &mut dyn AssetProvider,
    uri: &AssetUri,
    sources: &mut SourceStore,
    options: LoadOptions<'_>,
    watches: &mut AssetWatches,
) -> Result<LoadOutcome, BlueprintError> {
    *watches = AssetWatches::default();
    let roots = provider.package_roots().clone();
    let uri = roots
        .canonicalize(uri)
        .map_err(|error| invalid(SourceSpan::default(), format!("{uri}: {error}")))?;
    options.policies.check_asset(&uri, SourceSpan::default())?;
    sources.prune();
    let mut state = ProviderReads::new(provider, sources, watches, &roots, options);
    let Some(mode) = select_mode(&uri, &roots, options, &mut state)? else {
        return Ok(state.into_pending());
    };
    let package_manifest = mode.manifest_uri().cloned();
    let fs = ProviderPackage {
        mode,
        roots: &roots,
        state: RefCell::new(state),
    };
    let host_tags = crate::blueprint::source_compile::host_tag_names(options.custom_tags);
    let host_tags: Vec<_> = host_tags.iter().map(String::as_str).collect();
    let defaults;
    let compile_options = match options.compile_options {
        Some(options) => options,
        None => {
            defaults = CompileOptions::default().with_pack_mod(false);
            &defaults
        }
    };
    let output = fret_compiler::compile_package_with_host_tags(
        &fs,
        fs.mode.compiler_root(),
        None,
        compile_options,
        &host_tags,
    );
    let ProviderPackage { mode, state, .. } = fs;
    let mut state = state.into_inner();
    let bytes = output.abi_snapshot.as_ref().and(output.fretb.as_deref());
    let compilation = finish_compilation(&output, bytes, |path| {
        state.diagnostic_source(&mode.file(&roots, path)?)
    });
    if let Some(mut error) = state.error.take() {
        if error.diagnostics.is_empty()
            && let Err(compiler_error) = compilation
            && let Some(mut import) = compiler_error.diagnostics.into_iter().next()
        {
            error.span = import.span;
            import.message.clone_from(&error.message);
            error.diagnostics.push(import);
        }
        return Err(error);
    }
    if !state.pending.is_empty() {
        return Ok(state.into_pending());
    }
    let mut compilation = compilation?;
    let mut blueprint = UiBlueprint {
        package_roots: roots.clone(),
        package_manifest,
        asset_watches: Arc::new(state.watches.clone()),
        ..UiBlueprint::default()
    };
    for file in state.ready {
        blueprint.dependencies.push(file.dependency);
        blueprint.source_snapshots.push(file.snapshot);
        blueprint.declarations.extend(file.declarations);
    }
    compilation.declarations = blueprint.declarations.as_slice().into();
    blueprint.compilation = Some(Arc::new(compilation));
    Ok(LoadOutcome::Ready(blueprint))
}

fn select_mode(
    uri: &AssetUri,
    roots: &PackageRoots,
    options: LoadOptions<'_>,
    state: &mut ProviderReads<'_, '_>,
) -> Result<Option<PackageMode>, BlueprintError> {
    if let Some(ceiling) = options.ceiling
        && ceiling.child_containing(uri).is_none()
    {
        return Err(invalid(
            SourceSpan::default(),
            format!("asset `{uri}` is outside discovery ceiling `{ceiling}`"),
        ));
    }
    let document = || Some(PackageMode::document(uri, options.ceiling));
    if options.mode == AssetLoadMode::Document {
        return Ok(document());
    }
    let start = options.manifest.unwrap_or(uri);
    let Some(start) = AssetDirectory::of(start) else {
        return Ok(document());
    };
    let ceiling = options.ceiling.cloned().unwrap_or_else(|| start.root());
    if !start.is_within(&ceiling) {
        return Err(invalid(
            SourceSpan::default(),
            format!("asset `{uri}` is outside discovery ceiling `{ceiling}`"),
        ));
    }
    let mut next = Some(start);
    let mut depth = 0;
    let mut incomplete = None;
    while let Some(directory) = next {
        depth += 1;
        if depth > 64 {
            return Err(invalid(
                SourceSpan::default(),
                "package discovery ancestor limit exceeded",
            ));
        }
        let manifest = directory
            .file(roots, MANIFEST_FILENAME)
            .map_err(|error| invalid(SourceSpan::default(), format!("{directory}: {error}")))?;
        next = (directory != ceiling).then(|| directory.parent()).flatten();
        // An exact source grant still permits a standalone document. These probes may
        // only enter directories whose manifest the caller would be allowed to open.
        if let Err(error) = options
            .policies
            .check_asset(&manifest, SourceSpan::default())
        {
            if options.manifest.is_some() {
                return Err(error);
            }
            continue;
        }
        let absent = || {
            invalid(
                SourceSpan::default(),
                format!("E601: active package manifest `{manifest}` is unavailable"),
            )
        };
        let discovery = state.discover(&directory);
        state.watch_manifest(&directory, &manifest, &discovery);
        match discovery {
            AssetDiscovery::Unsupported if options.manifest.is_none() && incomplete.is_none() => {
                break;
            }
            AssetDiscovery::Unsupported if options.manifest.is_none() => continue,
            AssetDiscovery::Unsupported => return Err(absent()),
            AssetDiscovery::Pending => {
                state.note_pending(manifest);
                return Ok(None);
            }
            AssetDiscovery::Entries(entries) => {
                if let Some(error) = manifest_case_error(&directory, &entries) {
                    return Err(error);
                }
                if entries.iter().any(|entry| entry == MANIFEST_FILENAME) {
                    match state.fetch(&manifest)? {
                        AssetStatus::Ready { .. } => {
                            return Ok(Some(PackageMode::package(
                                directory, ceiling, manifest, roots,
                            )));
                        }
                        AssetStatus::Pending => return Ok(None),
                        AssetStatus::NotFound => return Err(absent()),
                        AssetStatus::Error(message) => {
                            return Err(invalid(
                                SourceSpan::default(),
                                format!("{manifest}: {message}"),
                            ));
                        }
                    }
                }
            }
            AssetDiscovery::Absent => {}
            AssetDiscovery::Partial(entries) => {
                if let Some(error) = manifest_case_error(&directory, &entries) {
                    return Err(error);
                }
                if entries.iter().any(|entry| entry == MANIFEST_FILENAME) {
                    return Err(invalid(
                        SourceSpan::default(),
                        format!(
                            "{manifest}: fret.toml was discovered, but another asset provider cannot list this directory"
                        ),
                    ));
                }
                incomplete.get_or_insert(manifest.clone());
            }
            AssetDiscovery::Denied(message) | AssetDiscovery::Failed(message) => {
                return Err(invalid(
                    SourceSpan::default(),
                    format!("{manifest}: {message}"),
                ));
            }
        }
        if options.manifest.is_some() {
            return Err(absent());
        }
    }
    if let Some(manifest) = incomplete {
        return Err(invalid(
            SourceSpan::default(),
            format!("{manifest}: an asset provider cannot complete package discovery"),
        ));
    }
    Ok(document())
}
