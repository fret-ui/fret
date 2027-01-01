use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
};

use fret_data::{
    asset::{AssetProvider, AssetUri},
    schema::EngineSchemaManifest,
};
use fret_tooling::{
    ByteSpan, Diagnostic as Issue, Severity, Source, TextEdit,
    diagnostics::DiagnosticTag as IssueTag,
    semantic::{RenameDocument, RenameError, plan_rename_with_catalog},
};
use serde_json::json;
use tower_lsp_server::{
    jsonrpc::{Error, Result},
    ls_types::{
        CodeAction, CodeActionKind, CodeActionParams, CodeActionResponse, Diagnostic,
        DiagnosticRelatedInformation, DiagnosticSeverity, DocumentChangeOperation, DocumentChanges,
        Location, NumberOrString, OneOf, Range, RenameFile, ResourceOp,
        TextDocumentContentChangeEvent, TextDocumentItem, TextDocumentPositionParams, Uri,
        WorkspaceEdit,
    },
};

use crate::{
    bindings::{BindingSymbols, read_indexes},
    files::{
        BuiltinSources, canonical_path, catalog_path, is_rust_source, is_source, lock_path,
        project_manifest, raw_file_path, read_text,
    },
    index::Location as SymbolLocation,
    positions::{apply_changes, document_edit, offset, range, span, text_edit},
    project::{Issue as ProjectIssue, Overlays, Project, locate_file},
};

#[derive(Debug)]
pub(crate) struct OpenDocument {
    raw_path: PathBuf,
    path: PathBuf,
    version: i32,
    pub(crate) source: Source,
    pub(crate) desynced: bool,
    pub(crate) change: Option<(String, Vec<TextEdit>)>,
    updated: u64,
}

#[derive(Clone, Copy)]
enum BindingQuery {
    Fret(ByteSpan),
    Rust { line: usize, byte: usize },
}

#[derive(PartialEq)]
struct BindingSite {
    path: PathBuf,
    span: ByteSpan,
    location: Location,
}

#[derive(PartialEq)]
struct BindingPair {
    fret: BindingSite,
    rust: BindingSite,
}

#[derive(Debug)]
pub(crate) struct Workspace {
    folders: BTreeMap<PathBuf, PathBuf>,
    projects: BTreeMap<PathBuf, Project>,
    open: BTreeMap<Uri, OpenDocument>,
    published: BTreeMap<Uri, Report>,
    published_manifests: BTreeSet<Uri>,
    builtin_sources: Arc<BuiltinSources>,
    explicit_catalog: Option<PathBuf>,
    engine_manifest: Option<EngineSchemaManifest>,
    generation: u64,
    capabilities: EditCapabilities,
    binding_symbols: RefCell<Option<(Source, Arc<BindingSymbols>)>>,
}

#[derive(Debug, Default)]
pub(crate) struct EditCapabilities {
    pub(crate) diagnostic_data: bool,
    pub(crate) document_changes: bool,
    pub(crate) rename_files: bool,
}

#[derive(Debug)]
struct Report {
    dependencies: BTreeSet<AssetUri>,
    fixes: Vec<(Diagnostic, Issue)>,
}

#[derive(Debug)]
pub(crate) struct Publication {
    pub(crate) uri: Uri,
    pub(crate) version: Option<i32>,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

impl Workspace {
    pub(crate) fn new(explicit_catalog: Option<PathBuf>) -> Self {
        Self {
            folders: BTreeMap::new(),
            projects: BTreeMap::new(),
            open: BTreeMap::new(),
            published: BTreeMap::new(),
            published_manifests: BTreeSet::new(),
            builtin_sources: Arc::default(),
            explicit_catalog,
            engine_manifest: None,
            generation: 0,
            capabilities: EditCapabilities::default(),
            binding_symbols: RefCell::default(),
        }
    }

    pub(crate) fn configure(
        &mut self,
        folders: Vec<Uri>,
        capabilities: EditCapabilities,
        engine_manifest: Option<EngineSchemaManifest>,
    ) {
        self.folders = folders.iter().filter_map(workspace_folder).collect();
        self.capabilities = capabilities;
        self.engine_manifest = engine_manifest;
    }

    pub(crate) fn folders(&mut self, added: Vec<Uri>, removed: Vec<Uri>) -> Vec<Publication> {
        for path in removed.iter().filter_map(raw_file_path) {
            self.folders.remove(&path);
        }
        self.folders
            .extend(added.iter().filter_map(workspace_folder));
        self.refresh(BTreeSet::new(), true)
    }

    pub(crate) fn open(&mut self, document: TextDocumentItem) -> Vec<Publication> {
        let Some(raw_path) =
            raw_file_path(&document.uri).filter(|path| is_source(path) || is_rust_source(path))
        else {
            return Vec::new();
        };
        let fret = is_source(&raw_path);
        let Some((_, path)) = locate_file(&self.folders, &self.builtin_sources, &raw_path, None)
        else {
            return Vec::new();
        };
        let path = path.into_owned();
        if self
            .open
            .get(&document.uri)
            .is_some_and(|open| open.version >= document.version)
        {
            return Vec::new();
        }
        let source = Source::new(document.uri.as_str(), document.text);
        self.generation += 1;
        self.open.insert(
            document.uri,
            OpenDocument {
                raw_path,
                path: path.clone(),
                version: document.version,
                source,
                desynced: false,
                change: None,
                updated: self.generation,
            },
        );
        if fret {
            self.refresh(BTreeSet::from([path]), false)
        } else {
            Vec::new()
        }
    }

    pub(crate) fn change(
        &mut self,
        uri: Uri,
        version: i32,
        changes: Vec<TextDocumentContentChangeEvent>,
    ) -> Vec<Publication> {
        let Some(open) = self
            .open
            .get_mut(&uri)
            .filter(|open| version > open.version)
        else {
            return Vec::new();
        };
        open.version = version;
        let full = changes.iter().rposition(|change| change.range.is_none());
        if open.desynced && full.is_none() {
            return Vec::new();
        }
        let Some((candidate, edits)) =
            apply_changes(&open.source, changes.into_iter().skip(full.unwrap_or(0)))
        else {
            open.desynced = true;
            self.generation += 1;
            open.updated = self.generation;
            let path = open.path.clone();
            if is_source(&path) {
                return self.refresh(BTreeSet::from([path]), false);
            }
            return Vec::new();
        };
        if !open.desynced && is_source(&open.raw_path) {
            open.change = Some((open.source.version().to_owned(), edits));
        }
        open.source = candidate;
        open.desynced = false;
        self.generation += 1;
        open.updated = self.generation;
        if !is_source(&open.raw_path) {
            return Vec::new();
        }
        let path = open.path.clone();
        let result = self.refresh(BTreeSet::from([path]), false);
        if let Some(doc) = self.open.get_mut(&uri) {
            doc.change = None;
        }
        result
    }

    pub(crate) fn close(&mut self, uri: Uri) -> Vec<Publication> {
        let Some(open) = self.open.remove(&uri) else {
            return Vec::new();
        };
        if !is_source(&open.raw_path) {
            return Vec::new();
        }
        self.published.remove(&uri);
        let mut results = vec![Publication {
            uri,
            version: None,
            diagnostics: Vec::new(),
        }];
        results.extend(self.refresh(BTreeSet::from([open.path]), false));
        results
    }

    pub(crate) fn disk_changed(&mut self, uris: Vec<Uri>) -> Vec<Publication> {
        let catalog_changed = |path: &Path| {
            catalog_path(path)
                || self.explicit_catalog.as_deref() == Some(path)
                || self
                    .projects
                    .values()
                    .any(|project| project.catalog_input() == Some(path))
        };
        let dirty: BTreeSet<_> = uris
            .iter()
            .filter_map(raw_file_path)
            .flat_map(|raw| {
                let canonical = canonical_path(&raw);
                // Also invalidate an import when a watched symlink changes its target.
                let lexical = raw
                    .parent()
                    .and_then(canonical_path)
                    .zip(raw.file_name())
                    .map(|(parent, name)| parent.join(name));
                [Some(raw), lexical, canonical].into_iter().flatten()
            })
            .filter(|path| is_source(path) || lock_path(path) || catalog_changed(path))
            .collect();
        if dirty.is_empty() {
            return Vec::new();
        }
        let reset = dirty
            .iter()
            .any(|path| lock_path(path) || catalog_changed(path));
        self.refresh(dirty, reset)
    }

    fn refresh(&mut self, dirty: BTreeSet<PathBuf>, reset: bool) -> Vec<Publication> {
        if reset {
            self.projects.clear();
        }
        let mut active = BTreeMap::<PathBuf, Vec<_>>::new();
        let mut results = Vec::new();
        let mut manifests = BTreeMap::<_, Vec<_>>::new();
        for (uri, document) in &self.open {
            if !is_source(&document.raw_path) {
                continue;
            }
            if let Some(root) = document_root(&self.folders, &self.builtin_sources, document) {
                active.entry(root).or_default().push((uri, document));
            } else if self.published.remove(uri).is_some() {
                results.push(Publication {
                    uri: uri.clone(),
                    version: Some(document.version),
                    diagnostics: Vec::new(),
                });
            }
        }
        let overlays = open_overlays(active.values().flatten().copied());
        self.projects.retain(|root, _| active.contains_key(root));
        for (root, docs) in active {
            let initial = !self.projects.contains_key(&root);
            let boundary = self
                .folders
                .values()
                .filter(|path| root.starts_with(path))
                .max_by_key(|path| path.components().count())
                .map(PathBuf::as_path);
            let project = self.projects.entry(root.clone()).or_insert_with(|| {
                Project::new(
                    root,
                    boundary,
                    self.builtin_sources.clone(),
                    self.explicit_catalog.as_deref(),
                )
            });
            let (affected, changed) = project.refresh(&overlays, &dirty, initial);
            for (client_uri, open) in docs {
                if open.desynced {
                    if self.published.remove(client_uri).is_some() {
                        results.push(Publication {
                            uri: client_uri.clone(),
                            version: Some(open.version),
                            diagnostics: Vec::new(),
                        });
                    }
                    continue;
                }
                let Some(uri) = project.files.logical(&open.path) else {
                    continue;
                };
                if project
                    .index
                    .source(&uri)
                    .is_some_and(|indexed| indexed.version() != open.source.version())
                {
                    if self.published.remove(client_uri).is_some() {
                        results.push(Publication {
                            uri: client_uri.clone(),
                            version: Some(open.version),
                            diagnostics: Vec::new(),
                        });
                    }
                    continue;
                }
                let traced = self
                    .published
                    .get(client_uri)
                    .is_some_and(|report| !report.dependencies.is_disjoint(&changed));
                if !initial && !affected.contains(&uri) && !traced {
                    continue;
                }
                let (issues, dependencies) =
                    project.inspect(&uri, &open.source, &overlays, self.engine_manifest.as_ref());
                let mut diagnostics = Vec::new();
                let mut fixes = Vec::new();
                self.generation += 1;
                for report in issues {
                    let mut diagnostic = convert_diagnostic(project, &uri, &open.source, &report);
                    let issue = report.diagnostic;
                    if self.capabilities.diagnostic_data
                        && issue.uri == uri.as_str()
                        && !issue.edits.is_empty()
                    {
                        let fix = json!([open.version, self.generation, diagnostics.len()]);
                        if let Some(data) = &mut diagnostic.data {
                            data["fix"] = fix;
                        } else {
                            diagnostic.data = Some(fix);
                        }
                        fixes.push((diagnostic.clone(), issue));
                    }
                    diagnostics.push(diagnostic);
                }
                self.published.insert(
                    client_uri.clone(),
                    Report {
                        dependencies,
                        fixes,
                    },
                );
                results.push(Publication {
                    uri: client_uri.clone(),
                    version: Some(open.version),
                    diagnostics,
                });
            }
            if let Some((logical, uri, source, issues)) = project.workspace_manifest_issues() {
                let diagnostics = manifests.entry(uri).or_default();
                for issue in issues {
                    let diagnostic = convert_diagnostic(project, &logical, &source, &issue);
                    if !diagnostics.contains(&diagnostic) {
                        diagnostics.push(diagnostic);
                    }
                }
            }
        }
        manifests.retain(|_, diagnostics| !diagnostics.is_empty());
        let current: BTreeSet<_> = manifests.keys().cloned().collect();
        for uri in self.published_manifests.difference(&current) {
            manifests.insert(uri.clone(), Vec::new());
        }
        self.published_manifests = current;
        results.extend(manifests.into_iter().map(|(uri, diagnostics)| Publication {
            uri,
            version: None,
            diagnostics,
        }));
        results
    }

    pub(crate) fn document(&self, uri: &Uri) -> Option<(&Project, AssetUri, &Source)> {
        let open = self.open.get(uri);
        let raw = if let Some(open) = open {
            Cow::Borrowed(open.raw_path.as_path())
        } else {
            Cow::Owned(raw_file_path(uri)?)
        };
        let (root, path) = locate_file(
            &self.folders,
            &self.builtin_sources,
            &raw,
            open.map(|doc| doc.path.as_path()),
        )?;
        let project = self.projects.get(&root)?;
        let logical = project.files.logical(&path)?;
        let source = project.index.source(&logical)?;
        if open.is_some_and(|open| open.desynced || open.source.version() != source.version())
            || project
                .open_uri(&path)
                .and_then(|uri| self.open.get(uri))
                .is_some_and(|open| open.desynced)
        {
            return None;
        }
        Some((project, logical, source))
    }

    pub(crate) fn at(
        &self,
        params: &TextDocumentPositionParams,
    ) -> Option<(&Project, AssetUri, &Source, usize)> {
        let (project, uri, source) = self.document(&params.text_document.uri)?;
        let byte = offset(source, params.position)?;
        Some((project, uri, source, byte))
    }

    pub(crate) fn definitions(&self, params: &TextDocumentPositionParams) -> Vec<Location> {
        if raw_file_path(&params.text_document.uri).is_some_and(|path| is_rust_source(&path)) {
            return self.rust_definition(params).into_iter().collect();
        }
        let Some((project, uri, _, byte)) = self.at(params) else {
            return Vec::new();
        };
        let targets = project.index.definitions(&uri, byte);
        let mut locations: Vec<_> = targets
            .iter()
            .cloned()
            .filter_map(|target| lsp_location(project, target))
            .collect();
        let files = &project.files;
        let boundary = &files.boundary;
        for target in targets {
            let Some(document) = project.index.semantic(&target.uri) else {
                continue;
            };
            let Some(path) = files.source_path(&target.uri) else {
                continue;
            };
            if self
                .binding_source(boundary, &path)
                .is_none_or(|(_, source)| source.version() != document.revision())
            {
                continue;
            }
            let manifest = path
                .parent()
                .and_then(|parent| project_manifest(parent, Some(boundary)).ok().flatten());
            let root = manifest
                .as_deref()
                .and_then(Path::parent)
                .unwrap_or(&files.root);
            let generated =
                self.binding_definition(&path, root, boundary, BindingQuery::Fret(target.span));
            if let Some(location) = generated
                && !locations.contains(&location)
            {
                locations.push(location);
            }
        }
        locations
    }

    fn rust_definition(&self, params: &TextDocumentPositionParams) -> Option<Location> {
        let requested = &params.text_document.uri;
        let raw = raw_file_path(requested)?;
        let open = self.open.get(requested);
        let (root, path) = locate_file(
            &self.folders,
            &self.builtin_sources,
            &raw,
            open.map(|doc| doc.path.as_path()),
        )?;
        let boundary = self
            .projects
            .get(&root)
            .map(|project| &project.files.boundary)
            .or_else(|| {
                self.folders
                    .values()
                    .filter(|folder| root.starts_with(folder))
                    .max_by_key(|folder| folder.components().count())
            })
            .unwrap_or(&root);
        let (_, rust) = self.binding_source(boundary, &path)?;
        if open.is_some_and(|doc| doc.desynced || doc.source.version() != rust.version()) {
            return None;
        }
        let byte = offset(&rust, params.position)?;
        self.binding_definition(
            &path,
            &root,
            boundary,
            BindingQuery::Rust {
                line: params.position.line as usize,
                byte,
            },
        )
    }

    fn binding_definition(
        &self,
        path: &Path,
        root: &Path,
        boundary: &Path,
        query: BindingQuery,
    ) -> Option<Location> {
        let mut documents = BTreeMap::new();
        for index in read_indexes(path, root, boundary) {
            let mut locate = |path: &Path, query: BindingQuery| {
                let document_at = |path: &Path, documents: &mut BTreeMap<_, _>| {
                    if !documents.contains_key(path) {
                        let (uri, source) = self.binding_source(boundary, path)?;
                        let mut cache = self.binding_symbols.borrow_mut();
                        let document = if let Some((previous, symbols)) = cache.as_ref()
                            && previous.uri() == source.uri()
                            && previous.version() == source.version()
                        {
                            Arc::clone(symbols)
                        } else {
                            let symbols = Arc::new(BindingSymbols::new(&source));
                            *cache = Some((source.as_ref().clone(), Arc::clone(&symbols)));
                            symbols
                        };
                        documents.insert(path.to_owned(), (uri, source, document));
                    }
                    Some(())
                };
                let fret_candidates;
                let candidates = match query {
                    BindingQuery::Fret(span) => {
                        document_at(path, &mut documents)?;
                        fret_candidates =
                            index.fret_candidates(span, &documents[path].2.declarations(span));
                        fret_candidates.as_slice()
                    }
                    BindingQuery::Rust { line, .. } => index.rust_candidates(line),
                };
                index.locate(candidates, |binding| {
                    let (fret, rust) = index.paths(binding, boundary)?;
                    let selected = match query {
                        BindingQuery::Fret(_) => &fret,
                        BindingQuery::Rust { .. } => &rust,
                    };
                    if selected != path {
                        return None;
                    }
                    document_at(&fret, &mut documents)?;
                    let (uri, source, document) = &documents[&fret];
                    let symbol = binding.fret_symbol(document)?;
                    let fret_span = symbol.span().bytes;
                    if matches!(query, BindingQuery::Fret(span) if span != fret_span) {
                        return None;
                    }
                    let (rust_uri, rust_source) = self.binding_source(boundary, &rust)?;
                    let rust_span = binding.rust_span(&document.document, symbol, &rust_source)?;
                    if matches!(query, BindingQuery::Rust { byte, .. } if !(rust_span.start..rust_span.end).contains(&byte)) {
                        return None;
                    }
                    Some(BindingPair {
                        fret: BindingSite {
                            path: fret,
                            span: fret_span,
                            location: Location::new(uri.clone(), range(source, fret_span)?),
                        },
                        rust: BindingSite {
                            path: rust,
                            span: rust_span,
                            location: Location::new(rust_uri, range(&rust_source, rust_span)?),
                        },
                    })
                })
            };
            let Some(pair) = locate(path, query) else {
                continue;
            };
            let pair = pair.ok()?;
            let (site, reverse) = match query {
                BindingQuery::Fret(_) => (
                    &pair.rust,
                    BindingQuery::Rust {
                        line: pair.rust.location.range.start.line as usize,
                        byte: pair.rust.span.start,
                    },
                ),
                BindingQuery::Rust { .. } => (&pair.fret, BindingQuery::Fret(pair.fret.span)),
            };
            return (locate(&site.path, reverse)?.ok()? == pair).then(|| site.location.clone());
        }
        None
    }

    fn binding_source(&self, root: &Path, path: &Path) -> Option<(Uri, Cow<'_, Source>)> {
        if !path.starts_with(root) {
            return None;
        }
        if let Some((uri, document)) = self
            .open
            .iter()
            .filter(|(_, doc)| {
                doc.path == path
                    && document_root(&self.folders, &self.builtin_sources, doc).is_some()
            })
            .max_by_key(|(_, doc)| doc.updated)
        {
            return (!document.desynced).then(|| (uri.clone(), Cow::Borrowed(&document.source)));
        }
        let uri = Uri::from_file_path(path)?;
        let source = Source::new(uri.as_str(), read_text(root, path)?);
        Some((uri, Cow::Owned(source)))
    }

    pub(crate) fn code_actions(&mut self, params: CodeActionParams) -> CodeActionResponse {
        let wants = |kind: &CodeActionKind| {
            params
                .context
                .only
                .as_ref()
                .is_none_or(|only| only.contains(kind) || only.contains(&CodeActionKind::EMPTY))
        };
        let client_uri = &params.text_document.uri;
        let Some(open) = self.open.get(client_uri) else {
            return Vec::new();
        };
        let Some((project, entry, source)) = self.document(client_uri) else {
            return Vec::new();
        };
        if project.files.disk_path(&entry).is_none() {
            return Vec::new();
        }
        let root = project.files.root.clone();
        let source = source.clone();
        let Some(selected) = span(&source, params.range) else {
            return Vec::new();
        };
        let mut actions = CodeActionResponse::new();
        if (wants(&CodeActionKind::REFACTOR) || wants(&CodeActionKind::REFACTOR_REWRITE))
            && !open.desynced
            && let Some(index) = project.index.semantic(&entry)
            && index.source() == source.text()
            && let Some(edit) = index.wrapper_forwarding_edit(selected.start, |from, path| {
                project.index.imported_document(from, path)
            })
            && let Some(workspace) = workspace_edit(
                &source,
                client_uri,
                open.version,
                &[edit],
                self.capabilities.document_changes,
            )
        {
            actions.push(
                CodeAction {
                    title: "Forward component parameters and exported parts".into(),
                    kind: Some(CodeActionKind::REFACTOR_REWRITE),
                    edit: Some(workspace),
                    ..CodeAction::default()
                }
                .into(),
            );
        }
        if !wants(&CodeActionKind::QUICKFIX) {
            return actions;
        }
        let Some(report) = self.published.get(client_uri) else {
            return actions;
        };
        if self.capabilities.rename_files
            && let Some(path) = project.mis_cased_input()
            && let Some(action) = case_rename(project, path, &params)
        {
            return vec![action.into()];
        }
        let fresh = params
            .context
            .diagnostics
            .iter()
            .any(|issue| issue.data.is_none())
            .then(|| {
                let overlays = open_overlays(self.open.iter().filter(|(_, doc)| {
                    document_root(&self.folders, &self.builtin_sources, doc).is_some()
                }));
                let project = self
                    .projects
                    .get_mut(&root)
                    .expect("active document project");
                let (issues, _) =
                    project.inspect(&entry, &source, &overlays, self.engine_manifest.as_ref());
                issues
                    .into_iter()
                    .filter_map(|fresh_issue| {
                        let issue = &fresh_issue.diagnostic;
                        if issue.uri != entry.as_str() || issue.edits.is_empty() {
                            return None;
                        }
                        let diagnostic = report
                            .fixes
                            .iter()
                            .find(|(_, cached)| cached == issue)
                            .map_or_else(
                                || convert_diagnostic(project, &entry, &source, &fresh_issue),
                                |(diagnostic, _)| diagnostic.clone(),
                            );
                        Some((diagnostic, fresh_issue.diagnostic))
                    })
                    .collect::<Vec<_>>()
            });
        actions.extend(fresh.as_deref().unwrap_or(&report.fixes).iter().filter_map(
            |(diagnostic, issue)| {
                let matches = params.context.diagnostics.iter().any(|received| {
                    received.code == diagnostic.code
                        && received.range == diagnostic.range
                        && received
                            .source
                            .as_ref()
                            .is_none_or(|source| source == "fret")
                        && received
                            .data
                            .as_ref()
                            .is_none_or(|data| diagnostic.data.as_ref() == Some(data))
                });
                if !matches
                    || selected.start > issue.span.end
                    || issue.span.start > selected.end
                    || source.apply(issue.version.as_deref()?, &issue.edits).ok()? == source
                {
                    return None;
                }
                let edit = workspace_edit(
                    &source,
                    client_uri,
                    open.version,
                    &issue.edits,
                    self.capabilities.document_changes,
                )?;
                Some(
                    CodeAction {
                        title: issue.fix.clone()?,
                        kind: Some(CodeActionKind::QUICKFIX),
                        diagnostics: Some(vec![diagnostic.clone()]),
                        edit: Some(edit),
                        is_preferred: Some(matches!(
                            issue.applicability,
                            None | Some(fret_tooling::Applicability::MachineApplicable)
                        )),
                        ..CodeAction::default()
                    }
                    .into(),
                )
            },
        ));
        actions
    }

    pub(crate) fn prepare(&self, params: &TextDocumentPositionParams) -> Option<Range> {
        let (project, uri, source, byte) = self.at(params)?;
        if let Some((target, span)) = project.index.import_at(&uri, byte) {
            self.validate_file_rename(project, target).ok()?;
            for (importer, _) in project.index.import_sites(target) {
                let (path, _, source) = writable(project, importer).ok()?;
                self.validated_version(project, importer, &path, source)
                    .ok()?;
            }
            return range(source, span);
        }
        let (name, prepared) = project.index.site(&uri, byte)?;
        self.rename_plan(project, &uri, byte, name).ok()?;
        for target in project.index.rename_documents(&uri, byte) {
            let (path, _, snapshot) = writable(project, &target).ok()?;
            self.validated_version(project, &target, &path, snapshot)
                .ok()?;
        }
        range(source, prepared)
    }

    pub(crate) fn rename(
        &self,
        params: &TextDocumentPositionParams,
        name: &str,
    ) -> Result<WorkspaceEdit> {
        if self
            .open
            .get(&params.text_document.uri)
            .is_some_and(|open| open.desynced)
        {
            return Err(Error::content_modified());
        }
        let (project, uri, _, byte) = self
            .at(params)
            .ok_or_else(|| Error::invalid_params("invalid document or position"))?;
        if project.index.rename_desynced(&uri, byte) {
            return Err(Error::content_modified());
        }
        if let Some((target, _)) = project.index.import_at(&uri, byte) {
            return self.rename_file(project, target, name);
        }
        let plan = self.rename_plan(project, &uri, byte, name)?;
        let mut edits = Vec::new();
        for document in plan {
            let target = project
                .files
                .package_roots()
                .resolve(document.document())
                .map_err(|_| Error::content_modified())?;
            let (path, target_uri, source) = writable(project, &target)?;
            if source.version() != document.revision() {
                return Err(Error::content_modified());
            }
            let version = self.validated_version(project, &target, &path, source)?;
            edits.push(
                document_edit(source, target_uri, version, document.edits())
                    .ok_or_else(Error::content_modified)?,
            );
        }
        let changes = if self.capabilities.document_changes {
            DocumentChanges::Edits(edits)
        } else {
            let mut changes = HashMap::<_, Vec<_>>::new();
            for edit in edits {
                changes.entry(edit.text_document.uri).or_default().extend(
                    edit.edits.into_iter().filter_map(|edit| match edit {
                        OneOf::Left(text) => Some(text),
                        OneOf::Right(_) => None,
                    }),
                );
            }
            return Ok(WorkspaceEdit {
                changes: Some(changes),
                ..WorkspaceEdit::default()
            });
        };
        Ok(WorkspaceEdit {
            document_changes: Some(changes),
            ..WorkspaceEdit::default()
        })
    }

    fn validate_file_rename(&self, project: &Project, target: &AssetUri) -> Result<PathBuf> {
        if !self.capabilities.rename_files
            || target.package_id().is_some()
            || project.index.import_sites(target).any(|(_, import)| {
                !import.path().starts_with("./") && !import.path().starts_with("../")
            })
        {
            return Err(Error::invalid_params(
                "file rename is unavailable for this source",
            ));
        }
        let (path, _, source) = writable(project, target)?;
        self.validated_version(project, target, &path, source)?;
        if !path.is_file() || project.files.disk_path(target).as_ref() != Some(&path) {
            return Err(Error::invalid_params(
                "rename requires a regular workspace file",
            ));
        }
        let parent = path.parent().ok_or_else(Error::content_modified)?;
        let manifest_path = project_manifest(parent, Some(&project.files.boundary))
            .map_err(|error| Error::invalid_params(error.into_message()))?;
        if let Some(manifest_path) = manifest_path {
            let base = manifest_path.parent().ok_or_else(Error::content_modified)?;
            let text = read_text(base, &manifest_path).ok_or_else(Error::content_modified)?;
            if self.open.values().any(|open| {
                open.path == manifest_path && (open.desynced || open.source.text() != text)
            }) {
                return Err(Error::content_modified());
            }
            let manifest = project
                .files
                .read_manifest(base, &text)
                .map_err(Error::invalid_params)?;
            if manifest
                .entry()
                .into_iter()
                .chain(manifest.exports().values().map(String::as_str))
                .any(|relative| canonical_path(&base.join(relative)).as_ref() == Some(&path))
            {
                return Err(Error::invalid_params(
                    "rename requires updating the package entry or exports in fret.toml",
                ));
            }
        }
        Ok(path)
    }

    fn rename_file(
        &self,
        project: &Project,
        target: &AssetUri,
        name: &str,
    ) -> Result<WorkspaceEdit> {
        let path = self.validate_file_rename(project, target)?;
        if name.contains(['/', '\\']) || !is_source(Path::new(name)) || AssetUri::new(name).is_err()
        {
            return Err(Error::invalid_params("expected a portable .fret filename"));
        }
        let destination = path.with_file_name(name);
        if destination.symlink_metadata().is_ok()
            || self.open.values().any(|open| open.path == destination)
        {
            return Err(Error::invalid_params("rename destination already exists"));
        }
        let edits = project.index.import_sites(target).try_fold(
            BTreeMap::<_, Vec<_>>::new(),
            |mut edits, (uri, import)| {
                let span = import.span().bytes;
                let source = project
                    .index
                    .source(uri)
                    .ok_or_else(Error::content_modified)?;
                let prefix = import
                    .path()
                    .rsplit_once('/')
                    .map_or(String::new(), |(dir, _)| format!("{dir}/"));
                let authored = &source.text()[span.start..span.end];
                let delimiter = authored.find('"').ok_or_else(Error::content_modified)?;
                let end = authored
                    .rfind('"')
                    .filter(|end| *end > delimiter)
                    .ok_or_else(Error::content_modified)?;
                let replacement = format!("{prefix}{name}");
                let replacement = if authored.starts_with('r') {
                    if replacement.contains(&authored[end..]) {
                        return Err(Error::invalid_params(
                            "filename conflicts with raw string delimiter",
                        ));
                    }
                    replacement
                } else {
                    serde_json::to_string(&replacement)
                        .map_err(|_| Error::internal_error())?
                        .trim_matches('"')
                        .to_owned()
                };
                edits.entry(uri).or_default().push(TextEdit::new(
                    span.start + delimiter + 1,
                    span.start + end,
                    replacement,
                ));
                Ok(edits)
            },
        )?;
        let mut operations = Vec::new();
        for (target, edits) in edits {
            let (path, uri, source) = writable(project, target)?;
            let version = self.validated_version(project, target, &path, source)?;
            operations.push(DocumentChangeOperation::Edit(
                document_edit(source, uri, version, &edits).ok_or_else(Error::content_modified)?,
            ));
        }
        operations.push(DocumentChangeOperation::Op(ResourceOp::Rename(
            RenameFile {
                old_uri: Uri::from_file_path(path).ok_or_else(Error::content_modified)?,
                new_uri: Uri::from_file_path(destination).ok_or_else(Error::content_modified)?,
                options: None,
                annotation_id: None,
            },
        )));
        Ok(WorkspaceEdit {
            document_changes: Some(DocumentChanges::Operations(operations)),
            ..WorkspaceEdit::default()
        })
    }

    fn rename_plan(
        &self,
        project: &Project,
        uri: &AssetUri,
        byte: usize,
        name: &str,
    ) -> Result<Vec<RenameDocument>> {
        let index = project
            .index
            .semantic(uri)
            .ok_or_else(Error::content_modified)?;
        let position = index.position(byte).ok_or_else(Error::content_modified)?;
        let (scopes, projections): (Vec<_>, Vec<_>) = project
            .index
            .projections()
            .map(|(uri, projection)| {
                (
                    project.index.scope(uri, project.catalog(), &project.files),
                    projection,
                )
            })
            .unzip();
        plan_rename_with_catalog(
            &projections,
            project.catalog(),
            &scopes,
            index.uri(),
            index.revision(),
            position,
            name,
        )
        .map_err(|error| match error {
            RenameError::Stale(_) => Error::content_modified(),
            _ => Error::invalid_params(error.to_string()),
        })
    }

    fn validated_version(
        &self,
        project: &Project,
        uri: &AssetUri,
        path: &Path,
        source: &Source,
    ) -> Result<Option<i32>> {
        if let Some(open) = project.open_uri(path).and_then(|uri| self.open.get(uri)) {
            if !open.desynced && open.source.version() == source.version() {
                return Ok(Some(open.version));
            }
        } else if let Ok(bytes) = project.files.read_source(uri)
            && bytes == source.text().as_bytes()
        {
            return Ok(None);
        }
        Err(Error::content_modified())
    }
}

fn workspace_edit(
    source: &Source,
    uri: &Uri,
    version: i32,
    edits: &[TextEdit],
    versioned: bool,
) -> Option<WorkspaceEdit> {
    if versioned {
        let document = document_edit(source, uri.clone(), Some(version), edits)?;
        Some(WorkspaceEdit {
            document_changes: Some(DocumentChanges::Edits(vec![document])),
            ..WorkspaceEdit::default()
        })
    } else {
        let changes = edits
            .iter()
            .map(|edit| text_edit(source, edit))
            .collect::<Option<Vec<_>>>()?;
        Some(WorkspaceEdit {
            changes: Some(HashMap::from([(uri.clone(), changes)])),
            ..WorkspaceEdit::default()
        })
    }
}

fn case_rename(project: &Project, path: &Path, params: &CodeActionParams) -> Option<CodeAction> {
    let diagnostic = params.context.diagnostics.iter().find(|diagnostic| {
        diagnostic.code == Some(NumberOrString::String("E601".into()))
            && diagnostic.range.start <= params.range.end
            && diagnostic.range.end >= params.range.start
    })?;
    let name = path.file_name()?.to_str()?;
    let exact = ["fret.toml", "fret.lock"]
        .into_iter()
        .find(|exact| name != *exact && name.eq_ignore_ascii_case(exact))?;
    let parent = path.parent()?;
    if !path.starts_with(&project.files.root) || !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let names = std::fs::read_dir(parent)
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.file_name()))
        .collect::<BTreeSet<_>>();
    if !names.contains(path.file_name()?) || names.contains(std::ffi::OsStr::new(exact)) {
        return None;
    }
    let temp = (0..128)
        .map(|index| parent.join(format!(".fret-case-rename-{index}")))
        .find(|path| {
            path.symlink_metadata()
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        })?;
    let rename = |old: &Path, new: &Path| {
        Some(DocumentChangeOperation::Op(ResourceOp::Rename(
            RenameFile {
                old_uri: Uri::from_file_path(old)?,
                new_uri: Uri::from_file_path(new)?,
                options: None,
                annotation_id: None,
            },
        )))
    };
    Some(CodeAction {
        title: format!("Rename {name} to {exact}"),
        kind: Some(CodeActionKind::QUICKFIX),
        diagnostics: Some(vec![diagnostic.clone()]),
        edit: Some(WorkspaceEdit {
            document_changes: Some(DocumentChanges::Operations(vec![
                rename(path, &temp)?,
                rename(&temp, &parent.join(exact))?,
            ])),
            ..WorkspaceEdit::default()
        }),
        is_preferred: Some(true),
        ..CodeAction::default()
    })
}

fn workspace_folder(uri: &Uri) -> Option<(PathBuf, PathBuf)> {
    let raw = raw_file_path(uri)?;
    let root = dunce::canonicalize(&raw).ok()?;
    root.is_dir().then_some((raw, root))
}

fn document_root(
    folders: &BTreeMap<PathBuf, PathBuf>,
    builtin: &BuiltinSources,
    doc: &OpenDocument,
) -> Option<PathBuf> {
    locate_file(folders, builtin, &doc.raw_path, Some(&doc.path)).map(|(root, _)| root)
}

fn open_overlays<'a>(docs: impl IntoIterator<Item = (&'a Uri, &'a OpenDocument)>) -> Overlays<'a> {
    let mut overlays = Overlays::new();
    for (uri, doc) in docs {
        if !is_source(&doc.raw_path) {
            continue;
        }
        // Versions are scoped to the client URI. Use the most recently synchronized buffer
        // if the editor has more than one URI open for the same file.
        let slot = overlays.entry(doc.path.as_path()).or_insert((uri, doc));
        if slot.1.updated < doc.updated {
            *slot = (uri, doc);
        }
    }
    overlays
}

fn writable<'a>(project: &'a Project, target: &AssetUri) -> Result<(PathBuf, Uri, &'a Source)> {
    let path = project
        .writable_path(target)
        .ok_or_else(|| Error::invalid_params("rename would edit a read-only source"))?;
    let uri = project.uri(target).ok_or_else(Error::content_modified)?;
    let source = project
        .index
        .source(target)
        .ok_or_else(Error::content_modified)?;
    Ok((path, uri, source))
}

pub(crate) fn lsp_location(project: &Project, location: SymbolLocation) -> Option<Location> {
    let source = project.index.source(&location.uri)?;
    Some(Location::new(
        project.uri(&location.uri)?,
        range(source, location.span)?,
    ))
}

fn versioned_lsp_location(
    project: &Project,
    uri: &str,
    span: ByteSpan,
    version: &str,
) -> Option<Location> {
    let uri = project.files.package_roots().resolve(uri).ok()?;
    if let Some(source) = project.index.source(&uri) {
        return (source.version() == version)
            .then(|| Some(Location::new(project.uri(&uri)?, range(source, span)?)))?;
    }
    let (uri, source) = project.manifest_source(&uri)?;
    (source.version() == version).then(|| Some(Location::new(uri, range(&source, span)?)))?
}

fn convert_diagnostic(
    project: &Project,
    uri: &AssetUri,
    source: &Source,
    report: &ProjectIssue,
) -> Diagnostic {
    let issue = &report.diagnostic;
    let local = issue.uri == uri.as_str();
    let foreign = (!local)
        .then(|| project.files.package_roots().resolve(&issue.uri).ok())
        .flatten();
    let primary = foreign.as_ref().and_then(|uri| {
        let location =
            versioned_lsp_location(project, uri.as_str(), issue.span, issue.version.as_deref()?)?;
        Some(DiagnosticRelatedInformation {
            location,
            message: issue.message.clone(),
        })
    });
    let related_information: Vec<_> = primary
        .into_iter()
        .chain(issue.related_spans.iter().filter_map(|related| {
            let location = versioned_lsp_location(
                project,
                related.uri(),
                related.span(),
                issue.related_span_version(related)?,
            )?;
            Some(DiagnosticRelatedInformation {
                location,
                message: related.message().to_owned(),
            })
        }))
        .chain(report.related.iter().filter_map(|related| {
            let location = versioned_lsp_location(
                project,
                related.uri(),
                related.span().bytes,
                related.revision(),
            )?;
            Some(DiagnosticRelatedInformation {
                location,
                message: "Related source".into(),
            })
        }))
        .collect();
    let span = if let Some(foreign) = &foreign {
        project
            .index
            .import_span(uri, foreign)
            .or_else(|| {
                project.dependency_manifest_span(uri, foreign, &project.index.dependencies(uri))
            })
            .unwrap_or_default()
    } else {
        issue.span
    };
    let range = range(source, span)
        .or_else(|| {
            range(
                source,
                ByteSpan {
                    start: span.start,
                    end: span.start,
                },
            )
        })
        .unwrap_or_default();
    let mut message = if foreign.is_some() {
        format!("{}: {}", issue.uri, issue.message)
    } else {
        issue.message.clone()
    };
    if let Some(help) = issue.help() {
        message.push_str(&format!("\nhelp: {help}"));
    } else if let Some(fix) = &issue.fix {
        message.push_str(&format!("\nFix: {fix}"));
    }
    let data = issue.lint_info().map(|(rule, group, help)| {
        message.push_str(&format!("\nhelp: {help}"));
        json!({"rule": rule, "group": group, "help": help})
    });
    Diagnostic {
        range,
        data,
        severity: Some(match issue.severity {
            Severity::Error => DiagnosticSeverity::ERROR,
            Severity::Warning => DiagnosticSeverity::WARNING,
        }),
        code: Some(NumberOrString::String(issue.code.to_owned())),
        tags: (local && !issue.tags.is_empty()).then(|| {
            issue
                .tags
                .iter()
                .map(|tag| match tag {
                    IssueTag::Deprecated => tower_lsp_server::ls_types::DiagnosticTag::DEPRECATED,
                })
                .collect()
        }),
        source: Some("fret".to_owned()),
        message,
        related_information: (!related_information.is_empty()).then_some(related_information),
        ..Diagnostic::default()
    }
}

#[cfg(test)]
mod incremental_tests {
    use super::*;
    use fret_tooling::DocumentIndex;
    use tower_lsp_server::ls_types::Position;

    #[test]
    fn lint_diagnostics_link_to_the_canonical_explanation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(
            root.join("fret.toml"),
            "[package]\nname = 'demo'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[lints]\nno-raw-duration = 'warn'\n",
        ).unwrap();
        let path = root.join("src/main.fret");
        let text =
            "@fret(1)\nexport component Main() { row() @transition(prop: .bg, duration: 80ms) }\n";
        std::fs::write(&path, text).unwrap();
        let mut workspace = Workspace::new(None);
        workspace.configure(
            vec![Uri::from_file_path(root).unwrap()],
            Default::default(),
            None,
        );
        let publications = workspace.open(TextDocumentItem {
            uri: Uri::from_file_path(path).unwrap(),
            language_id: "fret".into(),
            version: 1,
            text: text.into(),
        });
        let issue = publications
            .iter()
            .flat_map(|p| &p.diagnostics)
            .find(|d| d.code == Some(NumberOrString::String("no_raw_duration".into())))
            .unwrap_or_else(|| panic!("{publications:?}"));
        assert_eq!(
            issue.data,
            Some(json!({
                "rule": "no_raw_duration",
                "group": "craft",
                "help": "fret check --explain no_raw_duration"
            }))
        );
        assert!(
            issue
                .message
                .contains("fret check --explain no_raw_duration")
        );
    }

    #[test]
    fn identical_builtin_overlay_preserves_the_app_compilation_until_edited() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(
            root.join("fret.toml"),
            r#"[package]
name = "app"
version = "1.0.0"
role = "app"
entry = "src/main.fret"
[dependencies]
"@fret_ui/icons" = "0.1.0"
"#,
        )
        .unwrap();
        let path = root.join("src/main.fret");
        let entry = Uri::from_file_path(&path).unwrap();
        let text = "@fret(1)\nimport \"@fret_ui/icons\" as icons\nexport component Main() { icons::Icon(glyph: $icons::Icons.check) }\n";
        std::fs::write(&path, text).unwrap();
        let mut workspace = Workspace::new(None);
        workspace.configure(
            vec![Uri::from_file_path(root).unwrap()],
            Default::default(),
            None,
        );
        let document = |uri: &Uri, text: &str| TextDocumentItem {
            uri: uri.clone(),
            language_id: "fret".into(),
            version: 1,
            text: text.into(),
        };
        workspace.open(document(&entry, text));
        let module = |workspace: &Workspace| {
            let (project, id, _) = workspace.document(&entry).unwrap();
            Arc::clone(&project.linked(&id).unwrap().module)
        };
        // ProjectCompilation caches its checked module, so identity observes cache hits
        // without a timer or a protocol-only counter.
        let original = module(&workspace);
        let (project, _, _) = workspace.document(&entry).unwrap();
        let icons = AssetUri::new("@fret_ui/icons/src/index.fret").unwrap();
        let target = project.uri(&icons).unwrap();
        let source = project.index.source(&icons).unwrap().text().to_owned();
        workspace.open(document(&target, &source));
        assert!(Arc::ptr_eq(&original, &module(&workspace)));
        workspace.close(target.clone());
        assert!(Arc::ptr_eq(&original, &module(&workspace)));
        workspace.open(document(&target, &source));
        workspace.change(
            target.clone(),
            2,
            vec![TextDocumentContentChangeEvent {
                range: None,
                range_length: None,
                text: format!("\n{source}"),
            }],
        );
        let edited = module(&workspace);
        assert!(!Arc::ptr_eq(&original, &edited));
        workspace.close(target);
        assert!(!Arc::ptr_eq(&edited, &module(&workspace)));
        let (project, _, _) = workspace.document(&entry).unwrap();
        assert_eq!(project.index.source(&icons).unwrap().text(), source);
    }

    #[test]
    fn tail_change_keeps_green_prefix_and_matches_fresh_semantics() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let path = root.join("main.fret");
        let uri = Uri::from_file_path(&path).unwrap();
        let mut text = String::from("@fret(1)\n");
        for i in 0..1000 {
            text.push_str(&format!("state value_{i}: Int = 0\n"));
        }
        text.push_str("export component Main() { text(f\"{value_999}\") }\n");
        std::fs::write(&path, &text).unwrap();
        let mut workspace = Workspace::new(None);
        workspace.configure(
            vec![Uri::from_file_path(root).unwrap()],
            Default::default(),
            None,
        );
        workspace.open(TextDocumentItem {
            uri: uri.clone(),
            language_id: "fret".into(),
            version: 1,
            text,
        });
        let (project, id, _) = workspace.document(&uri).unwrap();
        let before = project.index.semantic(&id).unwrap().parse().root();
        workspace.change(
            uri.clone(),
            2,
            vec![TextDocumentContentChangeEvent {
                range: Some(Range::new(Position::new(1000, 23), Position::new(1000, 24))),
                range_length: Some(1),
                text: "3".into(),
            }],
        );
        let (project, id, source) = workspace.document(&uri).unwrap();
        assert!(source.text().contains("value_999: Int = 3"));
        assert_eq!(project.index.reparses, 1);
        let next = project.index.semantic(&id).unwrap();
        let stats = next.parse().reparse_stats();
        assert!(
            stats.local_reparses > 0 && stats.full_fallbacks == 0,
            "{stats:?}"
        );
        assert!((1..100).contains(&stats.scanned_bytes), "{stats:?}");
        let fresh = DocumentIndex::new(id.as_str(), source.text());
        assert!(fresh.parse().is_ok());
        assert_eq!(next.parse().root().green(), fresh.parse().root().green());
        assert_eq!(next.symbols(), fresh.symbols());
        assert_eq!(next.references(), fresh.references());
        assert_eq!(next.constructs(), fresh.constructs());
        assert!(
            before
                .children()
                .zip(next.parse().root().children())
                .take_while(|(a, b)| Arc::ptr_eq(a.green(), b.green()))
                .count()
                >= 999
        );
    }
}
