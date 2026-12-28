use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
};

use fret_data::{
    SourceSpan, SourceStore,
    asset::{
        AssetBytes, AssetDirectory, AssetDiscovery, AssetLoader, AssetProvider, AssetStatus,
        AssetUri, AssetWatches, LoadOutcome, PackageRoots,
    },
    patch::CompiledModule,
    schema::{DescriptorCatalog, EngineRegistryPins, EngineSchemaManifest, StyleGroup, TypeId},
};
use fret_tooling::{
    ByteSpan, Diagnostic, MAX_SOURCE_FILE_BYTES, Source,
    catalog::{CONTROL_CATALOG_SUFFIX, ProjectCatalog, ProjectCatalogError},
    check_blueprint, check_error,
    diagnostics::{deprecation_diagnostics, distinct_compiler_diagnostics, projection_diagnostics},
    project::{
        MANIFEST_FILENAME, MemoryPackageFs, ProjectCompilation, ProjectCompileSession,
        ProjectFiles, package_import, parse_manifest,
    },
    registry_lock::FRET_LOCK_FILE,
    semantic::Location,
};
use tower_lsp_server::ls_types::Uri;

use crate::{
    actions,
    files::{
        BuiltinSources, Files, canonical_path, eligible_package_path, package_children,
        package_path_escapes, project_manifest, raw_file_path, read, read_text,
    },
    index::Index,
    workspace::OpenDocument,
};

pub(crate) type Overlays<'a> = BTreeMap<&'a Path, (&'a Uri, &'a OpenDocument)>;

pub(crate) struct Issue {
    pub(crate) diagnostic: Diagnostic,
    pub(crate) related: Vec<Location>,
}

type RootInterfaces = BTreeMap<(AssetUri, u32), Vec<RootProperties>>;

#[derive(Default)]
struct EditorPackage<'a> {
    exports: BTreeMap<String, String>,
    dependencies: BTreeSet<&'a str>,
}

struct EditorSources {
    fs: MemoryPackageFs,
    root: String,
    uris: BTreeMap<String, AssetUri>,
}

#[derive(Clone)]
pub(crate) struct RootProperties {
    pub(crate) uri: AssetUri,
    pub(crate) tag: String,
    pub(crate) capability_mask: u8,
    pub(crate) exclusions: BTreeMap<String, u8>,
    allows: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

impl std::fmt::Debug for RootProperties {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RootProperties")
            .field("uri", &self.uri)
            .field("tag", &self.tag)
            .field("capability_mask", &self.capability_mask)
            .field("exclusions", &self.exclusions)
            .finish()
    }
}

impl RootProperties {
    pub(crate) fn allows_property(&self, name: &str) -> bool {
        (self.allows)(name)
    }

    pub(crate) fn style_groups(&self) -> Vec<StyleGroup> {
        // Exact mapping of capability mask bits (CAP_LAYOUT..CAP_A11Y) for custom non-builtin tags.
        let mut groups = Vec::new();
        for (bit, group) in [
            (1u8 << 0, StyleGroup::Layout),
            (1u8 << 1, StyleGroup::Paint),
            (1u8 << 3, StyleGroup::Typography),
            (1u8 << 5, StyleGroup::Motion),
            (1u8 << 6, StyleGroup::A11y),
        ] {
            if self.capability_mask & bit != 0 {
                groups.push(group);
            }
        }
        groups
    }
}

#[derive(Debug)]
pub(crate) struct Project {
    pub(crate) files: Files,
    pub(crate) index: Index,
    opened: BTreeMap<PathBuf, Uri>,
    identities: BTreeMap<AssetUri, PathBuf>,
    linked: BTreeMap<AssetUri, LinkedDocument>,
    catalog: ProjectCatalog,
    catalog_error: Option<ProjectCatalogError>,
    manifest: Option<PathBuf>,
    session: ProjectCompileSession,
    compilation: Option<ProjectCompilation>,
    root_interfaces: RefCell<BTreeMap<Option<AssetUri>, RootInterfaces>>,
}

#[derive(Clone, Debug)]
pub(crate) struct LinkedDocument {
    pub(crate) module: Arc<CompiledModule>,
    files: BTreeMap<AssetUri, Vec<u32>>,
}

fn package_root_interfaces(package: &ProjectCompilation, root: &Path) -> RootInterfaces {
    let Some(anchor) = root.ancestors().last() else {
        return RootInterfaces::new();
    };
    let relative = |path: &Path| {
        Some(
            path.strip_prefix(anchor)
                .ok()?
                .to_str()?
                .replace(std::path::MAIN_SEPARATOR, "/"),
        )
    };
    let Some(root) = relative(root) else {
        return RootInterfaces::new();
    };
    let mut fs = MemoryPackageFs::new();
    let inputs: Vec<_> = package
        .input_files()
        .filter_map(|(path, bytes)| Some((relative(&path)?, bytes)))
        .collect();
    let catalogs: BTreeSet<_> = inputs
        .iter()
        .filter_map(|(path, bytes)| {
            let dir = path.strip_suffix(MANIFEST_FILENAME)?.trim_end_matches('/');
            let (manifest, _, _) = parse_manifest(
                &fs,
                dir,
                std::str::from_utf8(bytes).ok()?,
                Some(&Default::default()),
            );
            relative(&anchor.join(dir).join(manifest?.controls?.catalog))
        })
        .collect();
    for (path, bytes) in inputs {
        if path.ends_with(".fret")
            || path.ends_with(MANIFEST_FILENAME)
            || path.ends_with(CONTROL_CATALOG_SUFFIX)
            || catalogs.contains(&path)
        {
            fs.insert_bytes(path, bytes.to_vec());
        }
    }
    let uris = package
        .sources
        .iter()
        .filter_map(|(path, source)| Some((relative(path)?, AssetUri::new(source.uri()).ok()?)))
        .collect();
    root_interfaces(&fs, &root, &uris)
}

fn root_interfaces(
    fs: &MemoryPackageFs,
    root: &str,
    uris: &BTreeMap<String, AssetUri>,
) -> RootInterfaces {
    let Some(model) = fs.root_prop_interfaces(root) else {
        return RootInterfaces::new();
    };
    let mut map: RootInterfaces = RootInterfaces::new();
    for (file, start, root) in model.forwarded_roots() {
        let Some(file_uri) = uris.get(file) else {
            continue;
        };
        let Some(target_uri) = uris.get(&root.path) else {
            continue;
        };
        let owned = root.clone();
        let props = RootProperties {
            uri: target_uri.clone(),
            tag: root.tag.clone(),
            capability_mask: root.capability_mask,
            exclusions: root.exclusions.clone(),
            allows: Arc::new(move |name: &str| owned.allows_property(name)),
        };
        map.entry((file_uri.clone(), start))
            .or_default()
            .push(props);
    }
    map
}

fn editor_manifest<'a>(
    package: &str,
    root: &str,
    dependencies: impl Iterator<Item = &'a str>,
    exports: &BTreeMap<String, String>,
) -> Option<String> {
    let name = serde_json::to_string(package).ok()?;
    let mut manifest =
        format!("[package]\nname = {name}\nversion = '0.0.0'\nrole = 'library'\n[exports]\n");
    for (key, file) in exports {
        let key = serde_json::to_string(key).ok()?;
        let file = serde_json::to_string(file).ok()?;
        writeln!(manifest, "{key} = {file}").ok()?;
    }
    manifest.push_str("[dependencies]\n");
    let parent = "../".repeat(root.split('/').count());
    for id in dependencies.filter(|id| *id != package) {
        let path = serde_json::to_string(&format!("{parent}packages/{id}")).ok()?;
        let key = serde_json::to_string(id).ok()?;
        writeln!(manifest, "{key} = {{ path = {path} }}").ok()?;
    }
    Some(manifest)
}

impl LinkedDocument {
    pub(crate) fn declaration_type(
        &self,
        uri: &str,
        span: fret_tooling::ByteSpan,
    ) -> Option<TypeId> {
        let mut types = self
            .files
            .get(&AssetUri::new(uri).ok()?)?
            .iter()
            .filter_map(|&file_id| {
                self.module.type_graph().declaration_type(SourceSpan {
                    file_id,
                    start: span.start,
                    len: span.end - span.start,
                })
            });
        let first = types.next()?;
        types.all(|ty| ty == first).then_some(first)
    }
}

impl Project {
    pub(crate) fn new(
        root: PathBuf,
        boundary: Option<&Path>,
        builtin_sources: Arc<BuiltinSources>,
        explicit: Option<&Path>,
    ) -> Self {
        let files = Files::new(root, boundary, builtin_sources);
        let index = Index::new(files.package_roots().clone());
        let (manifest, catalog, catalog_error) = match files.catalog(explicit) {
            Ok((manifest, catalog)) => (manifest, catalog, None),
            Err(error) => (None, ProjectCatalog::default(), Some(error)),
        };
        Self {
            files,
            index,
            opened: BTreeMap::new(),
            identities: BTreeMap::new(),
            linked: BTreeMap::new(),
            catalog,
            catalog_error,
            manifest,
            session: ProjectCompileSession::default(),
            compilation: None,
            root_interfaces: RefCell::default(),
        }
    }

    pub(crate) fn catalog(&self) -> &DescriptorCatalog {
        self.catalog.descriptors()
    }

    pub(crate) fn catalog_input(&self) -> Option<&Path> {
        self.catalog_error
            .as_ref()
            .map(|error| error.path.as_path())
            .or_else(|| self.catalog.path())
    }

    pub(crate) fn mis_cased_input(&self) -> Option<&Path> {
        let error = self.catalog_error.as_ref()?;
        (error.code == "E601").then_some(error.path.as_path())
    }

    pub(crate) fn refresh(
        &mut self,
        overlays: &Overlays<'_>,
        dirty: &BTreeSet<PathBuf>,
        initial: bool,
    ) -> (BTreeSet<AssetUri>, BTreeSet<AssetUri>) {
        let package_dirty = self.compilation.is_some()
            && dirty
                .iter()
                .any(|path| self.files.is_compilation_input(path));
        let overlay_transition = package_dirty
            && dirty.iter().all(|path| {
                self.opened.contains_key(path) != overlays.contains_key(path.as_path())
                    && path.is_file()
                    && self.files.logical(path).is_some()
            });
        let opened = overlays
            .iter()
            .filter_map(|(&path, &(uri, _))| Some((path, uri, self.files.logical(path)?)));
        self.opened = opened
            .clone()
            .map(|(path, uri, _)| (path.to_owned(), uri.clone()))
            .collect();
        let dirty = self.dirty_assets(dirty);
        let mut affected: BTreeSet<_> = dirty
            .iter()
            .flat_map(|uri| self.index.affected_by(uri))
            .collect();
        let mut seeds = dirty.clone();
        if initial {
            seeds.extend(self.files.workspace_sources());
            seeds.extend(opened.map(|(_, _, logical)| logical));
        }
        self.refresh_index(overlays, seeds);
        // The refreshed index has already selected the live overlay, disk or builtin
        // bytes. Keep publishing diagnostics even when this transition was a no-op.
        if package_dirty && !(overlay_transition && self.matches_compilation(&dirty)) {
            self.compilation = None;
            self.root_interfaces.get_mut().remove(&None);
        }
        affected.extend(dirty.iter().flat_map(|uri| self.index.affected_by(uri)));
        self.linked.retain(|uri, _| !affected.contains(uri));
        self.root_interfaces
            .get_mut()
            .retain(|entry, _| entry.as_ref().is_none_or(|uri| !affected.contains(uri)));
        (affected, dirty)
    }

    fn matches_compilation(&self, dirty: &BTreeSet<AssetUri>) -> bool {
        let Some(package) = &self.compilation else {
            return false;
        };
        !dirty.is_empty()
            && dirty.iter().all(|uri| {
                let Some(current) = self.index.source(uri) else {
                    return false;
                };
                package.sources.values().any(|compiled| {
                    compiled.uri() == uri.as_str() && compiled.text() == current.text()
                })
            })
    }

    fn refresh_index(&mut self, overlays: &Overlays<'_>, seeds: BTreeSet<AssetUri>) {
        let mut pending: Vec<_> = seeds.iter().cloned().collect();
        let mut visited = BTreeSet::new();
        while let Some(uri) = pending.pop() {
            if !visited.insert(uri.clone()) {
                continue;
            }
            if seeds.contains(&uri) || self.index.source(&uri).is_none() {
                if let Some(path) = self.files.source_path(&uri) {
                    self.identities.insert(uri.clone(), path);
                }
                let overlay = self
                    .files
                    .overlay_path(&uri, |path| overlays.contains_key(path))
                    .and_then(|path| overlays.get(path.as_path()));
                let source = match overlay {
                    Some((_, doc)) => (!doc.desynced).then(|| doc.source.with_uri(uri.as_str())),
                    None => (|| {
                        let AssetStatus::Ready { bytes, .. } = self.files.fetch(uri.as_str())
                        else {
                            return None;
                        };
                        std::str::from_utf8(bytes.as_ref())
                            .ok()
                            .map(|text| Source::new(uri.as_str(), text))
                    })(),
                };
                if let Some(source) = source {
                    self.index.insert(
                        uri.clone(),
                        source,
                        overlay.and_then(|(_, doc)| doc.change.as_ref()),
                        |from, path| self.files.resolve_import(from, path),
                    );
                } else if overlay.is_some() {
                    self.index.desync(&uri);
                } else {
                    self.index.remove(&uri);
                }
            }
            pending.extend(
                self.index
                    .import_targets(&uri)
                    .filter(|&target| !visited.contains(target))
                    .cloned(),
            );
        }
    }

    pub(crate) fn inspect(
        &mut self,
        entry: &AssetUri,
        source: &Source,
        overlays: &Overlays<'_>,
        manifest: Option<&EngineSchemaManifest>,
    ) -> (Vec<Issue>, BTreeSet<AssetUri>) {
        self.linked.remove(entry);
        let mut diagnostics = Vec::new();
        if let Some(error) = &self.catalog_error {
            let mut issue = error.diagnostic(entry.as_str());
            issue.message = format!("{}: {}", error.path.display(), issue.message);
            diagnostics.push(Issue {
                diagnostic: issue,
                related: Vec::new(),
            });
            return (diagnostics, BTreeSet::new());
        }
        let catalog = self.catalog();
        let dependencies = self.index.dependencies(entry);
        let documents: Vec<_> = dependencies
            .iter()
            .filter_map(|uri| self.index.projection(uri))
            .collect();
        let mut damaged = false;
        for projection in &documents {
            let Ok(uri) = self.files.package_roots().resolve(projection.index.uri()) else {
                continue;
            };
            let scope = self.index.scope(&uri, catalog, &self.files);
            let semantic = projection_diagnostics(projection, &documents, catalog, &scope);
            diagnostics.extend(semantic.into_iter().map(|mut semantic| Issue {
                related: std::mem::take(&mut semantic.related),
                diagnostic: semantic.into_diagnostic(),
            }));
            diagnostics.extend(
                deprecation_diagnostics(projection, &documents)
                    .into_iter()
                    .map(|diagnostic| Issue {
                        diagnostic,
                        related: Vec::new(),
                    }),
            );
            damaged |= !projection.index.parse().is_ok();
        }
        if self.manifest.is_some() || !damaged && self.files.is_embedded(entry) {
            return self.inspect_package(entry, diagnostics, overlays, manifest);
        }
        if damaged {
            return (diagnostics, dependencies);
        }
        let mut provider = Tracking {
            files: &mut self.files,
            entry: (entry, source),
            overlays,
            identities: &mut self.identities,
            dependencies: BTreeSet::new(),
        };
        let tags = self.catalog.tags();
        let mut watches = AssetWatches::default();
        let outcome = AssetLoader::new(&mut provider, &mut SourceStore::default())
            .with_custom_tags(tags)
            .load_with_watches(entry, &mut watches);
        provider
            .dependencies
            .extend(watches.files().iter().cloned());
        let compiled = match outcome {
            Ok(LoadOutcome::Ready(blueprint)) => {
                let (module, mut diagnostics) = check_blueprint(&blueprint, &mut provider, tags);
                let module = module.filter(|module| {
                    if let Some(expected) = manifest
                        && let Err(message) = check_manifest(module, expected)
                    {
                        let mut issue = Diagnostic::unresolved(entry.as_str(), message);
                        issue.code = "schema.manifest-mismatch";
                        diagnostics.push(issue);
                        return false;
                    }
                    true
                });
                if let Some(module) = module {
                    let mut files = BTreeMap::<_, Vec<_>>::new();
                    for (id, snapshot) in blueprint.source_snapshots.iter().enumerate() {
                        if let Some(uri) = snapshot.uri() {
                            files.entry(uri.clone()).or_default().push(id as u32);
                        }
                    }
                    self.linked
                        .insert(entry.clone(), LinkedDocument { module, files });
                }
                diagnostics
            }
            Ok(LoadOutcome::Pending { .. }) => vec![Diagnostic::unresolved(
                entry.as_str(),
                "waiting for an imported asset",
            )],
            Err(error) => check_error(&error, entry.as_str(), tags),
        };
        let compiler = distinct_compiler_diagnostics(
            diagnostics.iter().map(|item| &item.diagnostic),
            compiled,
        );
        for mut issue in compiler {
            let related = actions::decorate(&self.index, &mut issue)
                .into_iter()
                .collect();
            diagnostics.push(Issue {
                diagnostic: issue,
                related,
            });
        }
        sort_issues(&mut diagnostics);
        (diagnostics, provider.dependencies)
    }

    pub(crate) fn linked(&self, uri: &AssetUri) -> Option<&LinkedDocument> {
        self.linked.get(uri)
    }

    pub(crate) fn root_properties(
        &self,
        entry: &AssetUri,
        uri: &AssetUri,
        start: u32,
    ) -> Vec<RootProperties> {
        let mut interfaces = self.root_interfaces.borrow_mut();
        let roots = match (&self.compilation, &self.manifest) {
            (Some(package), Some(manifest))
                if package
                    .sources
                    .values()
                    .any(|source| source.uri() == entry.as_str()) =>
            {
                interfaces.entry(None).or_insert_with(|| {
                    package_root_interfaces(package, manifest.parent().unwrap_or(Path::new("")))
                })
            }
            _ => interfaces
                .entry(Some(entry.clone()))
                .or_insert_with(|| self.standalone_root_interfaces(entry)),
        };
        roots
            .get(&(uri.clone(), start))
            .cloned()
            .unwrap_or_default()
    }

    fn standalone_root_interfaces(&self, entry: &AssetUri) -> RootInterfaces {
        let Some(EditorSources { fs, root, uris }) = self.editor_package(entry) else {
            return RootInterfaces::new();
        };
        root_interfaces(&fs, &root, &uris)
    }

    fn editor_package(&self, entry: &AssetUri) -> Option<EditorSources> {
        let mut fs = MemoryPackageFs::new();
        let mut uris = BTreeMap::new();
        let mut packages = BTreeMap::<&str, EditorPackage<'_>>::new();
        let (root, entry_path) = self.files.source_package(entry).map_or_else(
            || ("editor", format!("src/{}", entry.rel_path())),
            |(package, path)| (package.name.as_str(), path),
        );
        for uri in self.index.dependencies(entry) {
            let Some(source) = self.index.source(&uri) else {
                continue;
            };
            let (name, path) = self.files.source_package(&uri).map_or_else(
                || ("editor", format!("src/{}", uri.rel_path())),
                |(package, path)| (package.name.as_str(), path),
            );
            let file = format!("packages/{name}/{path}");
            fs.insert_text(&file, source.text());
            uris.insert(file, uri);
        }
        for uri in uris.values() {
            let name = self.files.package_name(uri).unwrap_or("editor");
            for import in self.index.document(uri)?.imports() {
                let Some((id, export)) = package_import(&import.path) else {
                    continue;
                };
                let Some(target) = self.files.resolve_import(uri, &import.path) else {
                    continue;
                };
                let Some((package, path)) = self
                    .files
                    .source_package(&target)
                    .filter(|(package, _)| package.name == id)
                else {
                    continue;
                };
                let id = package.name.as_str();
                packages.entry(name).or_default().dependencies.insert(id);
                packages.entry(id).or_default().exports.insert(export, path);
            }
        }
        let exports = &mut packages.entry(root).or_default().exports;
        if !exports.values().any(|path| path == &entry_path) {
            let mut key = "./editor-entry".to_owned();
            while exports.contains_key(&key) {
                key.push('_');
            }
            exports.insert(key, entry_path);
        }
        for (name, package) in packages {
            let directory = format!("packages/{name}");
            let manifest = editor_manifest(
                name,
                &directory,
                package.dependencies.into_iter(),
                &package.exports,
            )?;
            fs.insert_text(format!("{directory}/{MANIFEST_FILENAME}"), manifest);
        }
        Some(EditorSources {
            fs,
            root: format!("packages/{root}"),
            uris,
        })
    }

    fn inspect_package(
        &mut self,
        entry: &AssetUri,
        mut issues: Vec<Issue>,
        overlays: &Overlays<'_>,
        manifest: Option<&EngineSchemaManifest>,
    ) -> (Vec<Issue>, BTreeSet<AssetUri>) {
        let embedded;
        let package = if self.manifest.is_some() {
            if self.compilation.is_none() {
                self.compilation = self.compile_package(overlays);
            }
            self.compilation.as_ref()
        } else {
            embedded = self
                .files
                .embedded_packages(Path::new("registry"))
                .and_then(|assets| {
                    assets.compile_entry_in(
                        &self.session,
                        entry,
                        |uri| self.overlay_bytes(uri, overlays),
                        None,
                    )
                });
            match &embedded {
                Ok(compilation) => compilation.as_ref(),
                Err(message) => {
                    issues.push(Issue {
                        diagnostic: Diagnostic::unresolved(entry.as_str(), message),
                        related: Vec::new(),
                    });
                    return (issues, BTreeSet::new());
                }
            }
        };
        let Some(package) = package else {
            let issue = Diagnostic::unresolved(entry.as_str(), "cannot read Fret package");
            issues.push(Issue {
                diagnostic: issue,
                related: Vec::new(),
            });
            return (issues, BTreeSet::new());
        };
        let dependencies = package
            .sources
            .values()
            .filter_map(|source| AssetUri::new(source.uri()).ok())
            .collect();
        let imports = self.index.dependencies(entry);
        let package_manifest = self
            .manifest
            .as_deref()
            .and_then(|path| self.files.logical(path))
            .or_else(|| {
                AssetUri::new(&format!("{}/{MANIFEST_FILENAME}", entry.package_id()?)).ok()
            });
        let workspace_manifest = self
            .files
            .workspace_manifest
            .as_deref()
            .and_then(|path| self.files.logical(path));
        let diagnostics = distinct_compiler_diagnostics(
            issues.iter().map(|item| &item.diagnostic),
            package
                .diagnostics
                .iter()
                .filter(|issue| {
                    issue.uri == entry.as_str()
                        || package_manifest
                            .as_ref()
                            .is_some_and(|uri| uri.as_str() == issue.uri)
                        || workspace_manifest
                            .as_ref()
                            .is_some_and(|uri| uri.as_str() == issue.uri)
                        || self
                            .files
                            .package_roots()
                            .resolve(&issue.uri)
                            .is_ok_and(|uri| {
                                imports.contains(&uri)
                                    || self
                                        .dependency_manifest_span(entry, &uri, &imports)
                                        .is_some()
                            })
                })
                .cloned()
                .collect(),
        );
        issues.extend(diagnostics.into_iter().map(|mut diagnostic| {
            let related = actions::decorate(&self.index, &mut diagnostic)
                .into_iter()
                .collect();
            Issue {
                diagnostic,
                related,
            }
        }));
        match package.checked_module() {
            Ok(Some(module)) => {
                if let Some(expected) = manifest
                    && let Err(message) = check_manifest(&module, expected)
                {
                    let mut diagnostic = Diagnostic::unresolved(entry.as_str(), message);
                    diagnostic.code = "schema.manifest-mismatch";
                    issues.push(Issue {
                        diagnostic,
                        related: Vec::new(),
                    });
                } else {
                    let mut files = BTreeMap::<_, Vec<_>>::new();
                    for (id, source) in package.source_file_ids() {
                        if let Ok(uri) = AssetUri::new(source.uri()) {
                            files.entry(uri).or_default().push(id);
                        }
                    }
                    self.linked
                        .insert(entry.clone(), LinkedDocument { module, files });
                }
            }
            Ok(None) => {}
            Err(error) => issues.extend(
                check_error(&error, entry.as_str(), self.catalog.tags())
                    .into_iter()
                    .map(|diagnostic| Issue {
                        diagnostic,
                        related: Vec::new(),
                    }),
            ),
        }
        sort_issues(&mut issues);
        (issues, dependencies)
    }

    pub(crate) fn dependency_manifest_span(
        &self,
        entry: &AssetUri,
        manifest: &AssetUri,
        imports: &BTreeSet<AssetUri>,
    ) -> Option<ByteSpan> {
        let path = self.files.disk_path(manifest)?;
        if !path
            .file_name()?
            .to_str()?
            .eq_ignore_ascii_case(MANIFEST_FILENAME)
        {
            return None;
        }
        let target = path.parent()?;
        let mut packages = Vec::new();
        for uri in imports {
            let Some(document) = self.index.document(uri) else {
                continue;
            };
            let outer_import = self.index.import_span(entry, uri).filter(|_| uri != entry);
            packages.extend(document.imports().iter().filter_map(|import| {
                let package = self.files.imported_package(uri, &import.path)?;
                Some((package, outer_import.unwrap_or(import.span.bytes)))
            }));
        }
        // A reachable package's manifest can fail compilation even when none of its sources
        // are imported. Walk the resolved package edges in entry import order.
        packages.sort_unstable_by_key(|(_, span)| span.start);
        let mut visited = BTreeSet::new();
        let mut pending = Vec::new();
        for (package, span) in packages {
            pending.push(package);
            while let Some(package) = pending.pop() {
                if package == target {
                    return Some(span);
                }
                if visited.insert(package) {
                    pending.extend(self.files.package_dependencies(package));
                }
            }
        }
        None
    }

    pub(crate) fn manifest_source(&self, logical: &AssetUri) -> Option<(Uri, Source)> {
        let path = self.files.source_path(logical)?;
        if !path
            .file_name()?
            .to_str()?
            .eq_ignore_ascii_case(MANIFEST_FILENAME)
        {
            return None;
        }
        let text = read_text(&self.files.boundary, &path)?;
        Some((
            Uri::from_file_path(path)?,
            Source::new(logical.as_str(), text),
        ))
    }

    pub(crate) fn workspace_manifest_issues(&self) -> Option<(AssetUri, Uri, Source, Vec<Issue>)> {
        let path = self.files.workspace_manifest.as_deref()?;
        let logical = self.files.logical(path)?;
        let (uri, source) = self.manifest_source(&logical)?;
        let mut diagnostics: Vec<_> = self
            .compilation
            .iter()
            .flat_map(|package| &package.diagnostics)
            .filter(|issue| {
                issue.uri == logical.as_str() && issue.version.as_deref() == Some(source.version())
            })
            .cloned()
            .collect();
        if let Some(error) = &self.catalog_error
            && error.path == path
        {
            diagnostics.push(error.diagnostic(logical.as_str()));
        }
        let issues = diagnostics
            .into_iter()
            .map(|diagnostic| Issue {
                diagnostic,
                related: Vec::new(),
            })
            .collect();
        Some((logical, uri, source, issues))
    }

    fn compile_package(&self, overlays: &Overlays<'_>) -> Option<ProjectCompilation> {
        let package = self.manifest.as_deref()?.parent()?;
        let boundary = &self.files.boundary;
        let embedded = self.files.embedded_packages(package.parent()?).ok()?;
        let eligible = |path: &Path| eligible_package_path(boundary, path);
        let fs = ProjectFiles::new(
            |path: &Path| {
                if eligible(path) {
                    if let Some((_, open)) = overlays.get(path) {
                        return (!open.desynced).then(|| open.source.text().as_bytes().to_vec());
                    }
                    if let Ok(bytes) = read(boundary, path, MAX_SOURCE_FILE_BYTES) {
                        return Some(bytes);
                    }
                }
                self.overlay_bytes(embedded.uri(path)?, overlays)
                    .or_else(|| embedded.read(path))
            },
            |path: &Path| {
                let mut names = package_children(boundary, &embedded, path);
                if eligible(path) {
                    names.extend(
                        overlays
                            .keys()
                            .filter(|file| file.parent() == Some(path))
                            .filter_map(|file| Some(file.file_name()?.to_str()?.to_owned())),
                    );
                }
                Some(names.into_iter().collect())
            },
            |path: &Path| package_path_escapes(boundary, &embedded, path),
        );
        self.session
            .compile(&self.catalog.package_files(&fs, package), package, |path| {
                self.files
                    .logical(path)
                    .filter(|_| {
                        embedded.uri(path).is_none()
                            || eligible(path) && (path.is_file() || overlays.contains_key(path))
                    })
                    .or_else(|| embedded.uri(path).cloned())
                    .map_or_else(|| path.display().to_string(), |uri| uri.to_string())
            })
    }

    fn overlay_bytes(&self, uri: &AssetUri, overlays: &Overlays<'_>) -> Option<Vec<u8>> {
        let path = self
            .files
            .overlay_path(uri, |path| overlays.contains_key(path))?;
        let (_, open) = overlays.get(path.as_path())?;
        (!open.desynced).then(|| open.source.text().as_bytes().to_vec())
    }

    pub(crate) fn uri(&self, logical: &AssetUri) -> Option<Uri> {
        self.files
            .overlay_path(logical, |path| self.opened.contains_key(path))
            .and_then(|path| self.opened.get(&path).cloned())
            .or_else(|| self.files.uri(logical, self.index.source(logical)?.text()))
    }

    pub(crate) fn open_uri(&self, path: &Path) -> Option<&Uri> {
        self.opened.get(path)
    }

    pub(crate) fn writable_path(&self, logical: &AssetUri) -> Option<PathBuf> {
        let disk = self.files.disk_path(logical)?;
        let path = self.files.source_path(logical)?;
        if self.identities.get(logical) != Some(&path) {
            return None;
        }
        if let Some(uri) = self.opened.get(&path) {
            return (canonical_path(&raw_file_path(uri)?)? == path).then_some(path);
        }
        (disk == path && path.is_file()).then_some(path)
    }

    fn dirty_assets(&self, paths: &BTreeSet<PathBuf>) -> BTreeSet<AssetUri> {
        paths
            .iter()
            .filter_map(|path| self.files.logical(path))
            .chain(
                self.identities
                    .iter()
                    .filter(|(logical, path)| {
                        paths.contains(*path)
                            || self
                                .files
                                .disk_path(logical)
                                .is_some_and(|disk| paths.contains(&disk))
                    })
                    .map(|(logical, _)| logical.clone()),
            )
            .collect()
    }
}

fn sort_issues(issues: &mut Vec<Issue>) {
    issues.sort_by(|a, b| {
        let (a, b) = (&a.diagnostic, &b.diagnostic);
        (&a.uri, a.span, a.code, &a.message).cmp(&(&b.uri, b.span, b.code, &b.message))
    });
    issues.dedup_by(|a, b| a.diagnostic == b.diagnostic && a.related == b.related);
}

fn check_manifest(module: &CompiledModule, expected: &EngineSchemaManifest) -> Result<(), String> {
    let pins = EngineRegistryPins {
        intrinsics: expected.intrinsics.clone(),
        codecs: expected.codecs.clone(),
        directives: expected.directives.clone(),
        capabilities: expected.capabilities.clone(),
        reflection: expected.reflection.clone(),
    };
    let actual = module
        .engine_schema_manifest(expected.engine_contract, pins)
        .map_err(|error| error.to_string())?;
    if &actual == expected {
        Ok(())
    } else {
        Err(format!(
            "Engine schema manifest mismatch. Expected {}, got {}",
            expected.try_digest().map_err(|error| error.to_string())?,
            actual.try_digest().map_err(|error| error.to_string())?
        ))
    }
}

struct Tracking<'a, 'open> {
    files: &'a mut Files,
    entry: (&'a AssetUri, &'a Source),
    overlays: &'a Overlays<'open>,
    identities: &'a mut BTreeMap<AssetUri, PathBuf>,
    dependencies: BTreeSet<AssetUri>,
}

impl AssetProvider for Tracking<'_, '_> {
    fn package_roots(&self) -> &PackageRoots {
        self.files.package_roots()
    }

    fn discover(&mut self, directory: &AssetDirectory) -> AssetDiscovery {
        self.files.discover(directory).with_entries(
            std::iter::once(self.entry.0.clone())
                .chain(
                    self.overlays
                        .keys()
                        .filter_map(|path| self.files.logical(path)),
                )
                .filter_map(|uri| directory.child_containing(&uri).map(str::to_owned)),
        )
    }

    fn companion_palette_candidates(&self, package: &str) -> Vec<AssetUri> {
        self.files.companion_palette_candidates(package)
    }

    fn fetch(&mut self, uri: &str) -> AssetStatus {
        if let Ok(uri) = self.package_roots().resolve(uri) {
            self.dependencies.insert(uri.clone());
            let source = if uri == *self.entry.0 {
                Some(self.entry.1)
            } else {
                let source = self
                    .files
                    .overlay_path(&uri, |path| self.overlays.contains_key(path))
                    .and_then(|path| self.overlays.get(path.as_path()));
                if let Some(path) = self.files.source_path(&uri) {
                    self.identities.entry(uri).or_insert(path);
                }
                if source.is_some_and(|(_, doc)| doc.desynced) {
                    return AssetStatus::Pending;
                }
                source.map(|(_, doc)| &doc.source)
            };
            if let Some(source) = source {
                return AssetStatus::Ready {
                    bytes: AssetBytes::Shared(source.text().as_bytes().into()),
                    rev: u64::from_str_radix(&source.version()[..16], 16).unwrap_or_default(),
                };
            }
        }
        self.files.fetch(uri)
    }

    fn revision(&self, uri: &str) -> Option<u64> {
        self.files.revision(uri)
    }
}

pub(crate) fn locate_file<'a>(
    folders: &BTreeMap<PathBuf, PathBuf>,
    builtin: &BuiltinSources,
    raw: &Path,
    opened_path: Option<&'a Path>,
) -> Option<(PathBuf, Cow<'a, Path>)> {
    // Pick the workspace from the spelling the client opened. An escaped symlink must not
    // fall through to the standalone-file root or another configured workspace.
    let configured = folders
        .iter()
        .filter(|(folder, root)| raw.starts_with(folder) || raw.starts_with(root))
        .max_by_key(|(folder, root)| {
            if raw.starts_with(folder) {
                folder
            } else {
                root
            }
            .components()
            .count()
        })
        .map(|(_, root)| root)
        .or_else(|| {
            if folders.is_empty() {
                return None;
            }
            // An editor can spell an ancestor of the workspace differently. Match workspace
            // ancestors without letting a link inside one workspace switch to a sibling.
            raw.ancestors()
                .skip(1)
                .filter_map(canonical_path)
                .filter_map(|ancestor| {
                    folders
                        .values()
                        .find(|root| root.as_path() == ancestor.as_path())
                })
                .reduce(|inner, outer| {
                    if inner.starts_with(outer) {
                        inner
                    } else {
                        outer
                    }
                })
        });
    let path = match opened_path {
        Some(path) => Cow::Borrowed(path),
        None => Cow::Owned(canonical_path(raw)?),
    };
    let root = if let Some(root) = builtin
        .root()
        .filter(|root| raw.starts_with(root) && path.starts_with(root))
    {
        root.to_owned()
    } else if let Some(root) = configured {
        if !path.starts_with(root) {
            return None;
        }
        project_root(path.parent()?, Some(root)).unwrap_or_else(|| root.to_owned())
    } else if let Some(root) = builtin.root().filter(|root| path.starts_with(root)) {
        root.to_owned()
    } else {
        let parent = path.parent()?;
        project_root(parent, None).unwrap_or_else(|| {
            parent
                .ancestors()
                .find(|path| path.join(FRET_LOCK_FILE).is_file())
                .unwrap_or(parent)
                .to_owned()
        })
    };
    Some((root, path))
}

fn project_root(start: &Path, boundary: Option<&Path>) -> Option<PathBuf> {
    let manifest = match project_manifest(start, boundary) {
        Ok(manifest) => manifest?,
        Err(error) if error.path.is_file() => error.path,
        Err(_) => return None,
    };
    manifest.parent().map(Path::to_owned)
}
