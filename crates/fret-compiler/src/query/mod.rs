//! Session-local query graph with request-scoped topological evaluation.
mod frontend;
mod surface;
use crate::hir::{self, HirModule, ItemTree, Lowered, SourceMap};
pub use frontend::FrontendStatus;
use frontend::Snapshot;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use surface::{Resolved, Selection};
/// Stable file identity supplied by the session owner.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(u32);
impl FileId {
    /// Construct a file identity in this session's namespace.
    pub const fn new(id: u32) -> Self {
        Self(id)
    }
}

/// The package boundary used for import visibility.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PackageId(u32);
impl PackageId {
    /// Construct a package identity in this session.
    pub const fn new(id: u32) -> Self {
        Self(id)
    }
}
/// Bindings from decoded import paths to files in this session.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Manifest {
    package: PackageId,
    paths: BTreeMap<String, FileId>,
}
impl Manifest {
    /// Construct a manifest for one package.
    pub fn new(package: PackageId, paths: BTreeMap<String, FileId>) -> Self {
        Self { package, paths }
    }
    /// Owning package.
    pub fn package(&self) -> PackageId {
        self.package
    }
}
impl<const N: usize> From<[(String, FileId); N]> for Manifest {
    fn from(paths: [(String, FileId); N]) -> Self {
        Self::new(PackageId::default(), paths.into())
    }
}
/// Query families used for per-stage telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum QueryKind {
    /// Source bytes.
    Source,
    /// Import path bindings.
    Manifest,
    /// Lossless syntax.
    Parse,
    /// Fused structural lowering, including source locations.
    Lower,
    /// Position-independent headers.
    ItemTree,
    /// External structural inputs after resolving reachable declarations.
    InterfaceHash,
    /// Body contents, independent of positions.
    Hir,
    /// Imported interfaces, independent of implementations.
    Imports,
    /// Only selected dependency names.
    Selection,
    /// Local body facts and imported contracts.
    ModuleSummary,
}
use QueryKind as Q;
type Key = (QueryKind, FileId);
type Revision = u64;
/// Failures are returned to the requesting caller and never cached as successes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryError {
    /// The requested source does not exist in the session.
    MissingSource(FileId),
    /// No file was bound for the imported path.
    MissingImport(FileId, String),
    /// An explicit re-export target was missing, private, or narrower than the re-export visibility (E603).
    Visibility {
        /// Originating module.
        file: FileId,
        /// Requested binding.
        name: String,
    },
    /// A repeated active query, including the closing edge.
    Cycle(Vec<(QueryKind, FileId)>),
    /// Strict queries cannot consume an invalid snapshot.
    Frontend(FileId, FrontendStatus),
    /// An arena or range exceeded its budget.
    Arena(hir::ArenaError),
    /// Internal query key and value variants disagree.
    InconsistentValue,
}
/// Cumulative counts for one query family since the last reset.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct QueryStats {
    /// Already verified during this revision.
    pub hits: u64,
    /// Actual query executions, including equal outputs.
    pub recomputes: u64,
    /// Verified unchanged dependencies or equal recomputed values.
    pub early_cutoffs: u64,
    /// Memo records removed by the capacity policy.
    pub evictions: u64,
}

/// Resolved structural input fingerprint. Wave 2 owns type checking.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct InterfaceHash(pub u64);
/// Imported contracts and local structural facts.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ModuleSummary {
    /// External view.
    pub interface: InterfaceHash,
    /// Same-package view.
    pub package_surface: InterfaceHash,
    /// Direct selected dependencies, in lexical order.
    pub imports: Arc<[(FileId, InterfaceHash)]>,
    /// Number of retained nodes.
    pub nodes: usize,
    /// Per-declaration contents in lexical order.
    pub contents: Box<[u64]>,
}
#[derive(Clone, Debug, PartialEq)]
enum Value {
    Parse(Snapshot),
    Lower(Arc<Lowered>, Arc<str>),
    Items(Arc<ItemTree>),
    Hir(Arc<HirModule>),
    Bindings(Arc<[FileId]>),
    Selected(Arc<Selection>),
    Resolved(Arc<Resolved>),
    Interface(InterfaceHash),
    Summary(Arc<ModuleSummary>),
}
#[derive(Debug)]
struct Memo {
    changed_at: Revision,
    verified_at: Revision,
    used: u64,
    deps: Vec<(Key, Revision)>,
    value: Value,
}
/// A session owns all inputs, clock stamps, and memoized query results.
#[derive(Debug)]
pub struct QueryDb {
    revision: Revision,
    sources: BTreeMap<FileId, (Arc<str>, Revision)>,
    manifests: BTreeMap<FileId, Manifest>,
    memos: BTreeMap<Key, Memo>,
    lru: BTreeSet<(u64, Key)>,
    clock: u64,
    capacity: usize,
    stats: BTreeMap<Q, QueryStats>,
}
impl Default for QueryDb {
    fn default() -> Self {
        Self::new(256)
    }
}
macro_rules! extract {
    ($v:expr,$kind:ident) => {
        match $v {
            Value::$kind(v) => v,
            _ => return Err(QueryError::InconsistentValue),
        }
    };
}
impl QueryDb {
    /// Bound the number of resident records between requests.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            revision: 0,
            sources: BTreeMap::new(),
            manifests: BTreeMap::new(),
            memos: BTreeMap::new(),
            lru: BTreeSet::new(),
            clock: 0,
            stats: BTreeMap::new(),
        }
    }
    /// Replace source bytes only on a real edit.
    pub fn set_source(&mut self, file: FileId, source: Arc<str>) {
        if self.sources.get(&file).is_none_or(|(s, _)| *s != source) {
            self.revision += 1;
            self.sources.insert(file, (source, self.revision));
        }
    }
    /// Remove a source and invalidate all readers.
    pub fn remove_source(&mut self, file: FileId) {
        if self.sources.remove(&file).is_some() {
            self.revision += 1;
        }
    }
    /// Replace package and import bindings.
    pub fn set_manifest(&mut self, file: FileId, manifest: Manifest) {
        if self.manifests.get(&file) != Some(&manifest) {
            self.revision += 1;
            self.manifests.insert(file, manifest);
        }
    }
    /// Remove path bindings and package membership.
    pub fn remove_manifest(&mut self, file: FileId) {
        if self.manifests.remove(&file).is_some() {
            self.revision += 1;
        }
    }
    /// Current input revision.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Number of resident memo entries.
    pub fn memo_count(&self) -> usize {
        self.memos.len()
    }
    /// Inspect one family of query counters.
    pub fn stats(&self, kind: QueryKind) -> QueryStats {
        self.stats.get(&kind).copied().unwrap_or_default()
    }
    /// Begin a new observation interval without invalidating results.
    pub fn reset_stats(&mut self) {
        self.stats.clear()
    }
    /// Retain at most this many of the most recently accessed entries.
    pub fn evict_lru(&mut self, retain: usize) {
        while self.memos.len() > retain {
            let Some((_, key)) = self.lru.pop_first() else {
                break;
            };
            self.memos.remove(&key);
            self.stats.entry(key.0).or_default().evictions += 1;
        }
    }

    fn request<T>(
        &mut self,
        run: impl FnOnce(&mut Self) -> Result<T, QueryError>,
    ) -> Result<T, QueryError> {
        let result = run(self);
        self.evict_lru(self.capacity);
        result
    }
    fn touch(&mut self, key: Key) {
        if let Some(m) = self.memos.get_mut(&key) {
            self.lru.remove(&(m.used, key));
            self.clock += 1;
            m.used = self.clock;
            self.lru.insert((m.used, key));
        }
    }
    fn current(&mut self, key: Key) -> Option<Value> {
        let m = self.memos.get(&key)?;
        if m.verified_at != self.revision {
            return None;
        }
        let value = m.value.clone();
        self.stats.entry(key.0).or_default().hits += 1;
        self.touch(key);
        Some(value)
    }
    // Inputs to a stage are read before its execution. Dynamic edges are replaced in
    // full on every recomputation, so deleted imports are never verified by mistake.
    fn stage(
        &mut self,
        key: Key,
        edges: &[Key],
        compute: impl FnOnce(Option<&Value>) -> Result<Value, QueryError>,
    ) -> Result<Value, QueryError> {
        if let Some(v) = self.current(key) {
            return Ok(v);
        }
        let deps = edges
            .iter()
            .map(|&k| {
                let stamp = if k.0 == Q::Source {
                    self.sources.get(&k.1).map(|s| s.1)
                } else {
                    self.memos.get(&k).map(|m| m.changed_at)
                };
                Ok((k, stamp.ok_or(QueryError::InconsistentValue)?))
            })
            .collect::<Result<Vec<_>, QueryError>>()?;
        let stats = self.stats.entry(key.0).or_default();
        let old = self.memos.get(&key);
        let projection = matches!(key.0, Q::Manifest | Q::Selection);
        let (value, changed_at) = if let Some(m) = old
            && m.deps == deps
            && !projection
        {
            stats.early_cutoffs += 1;
            (m.value.clone(), m.changed_at)
        } else {
            let next = compute(old.map(|m| &m.value))?;
            stats.recomputes += 1;
            if let Some(m) = old
                && m.value == next
            {
                stats.early_cutoffs += 1;
                (m.value.clone(), m.changed_at)
            } else {
                (next, self.revision)
            }
        };
        let used = old.map_or(0, |m| m.used);
        self.memos.insert(
            key,
            Memo {
                value: value.clone(),
                changed_at,
                verified_at: self.revision,
                used,
                deps,
            },
        );
        self.touch(key);
        Ok(value)
    }
    fn snapshot(&mut self, file: FileId) -> Result<Snapshot, QueryError> {
        let source = self
            .sources
            .get(&file)
            .ok_or(QueryError::MissingSource(file))?
            .0
            .clone();
        Ok(extract!(
            self.stage((Q::Parse, file), &[(Q::Source, file)], |_| Ok(
                Value::Parse(Snapshot::parse(source))
            ))?,
            Parse
        ))
    }
    fn lower(&mut self, file: FileId) -> Result<Arc<Lowered>, QueryError> {
        let snap = self.snapshot(file)?;
        let status = snap.status();
        if status != FrontendStatus::Valid {
            return Err(QueryError::Frontend(file, status));
        }
        let source = self
            .sources
            .get(&file)
            .ok_or(QueryError::MissingSource(file))?
            .0
            .clone();
        let value = self.stage((Q::Lower, file), &[(Q::Parse, file)], |old| {
            let previous = match old {
                Some(Value::Lower(prev, source)) => Some((prev.as_ref(), source.as_ref())),
                _ => None,
            };
            let mut result = snap.lower(previous)?;
            if let Some((prev, _)) = previous
                && let Some(hir) = Arc::get_mut(&mut result.hir)
            {
                hir.reuse(&result.items, prev);
            }
            Ok(Value::Lower(Arc::new(result), source))
        })?;
        match value {
            Value::Lower(result, _) => Ok(result),
            _ => Err(QueryError::InconsistentValue),
        }
    }
    fn items(&mut self, file: FileId) -> Result<Arc<ItemTree>, QueryError> {
        let l = self.lower(file)?;
        Ok(extract!(
            self.stage((Q::ItemTree, file), &[(Q::Lower, file)], |_| Ok(
                Value::Items(l.items.clone())
            ))?,
            Items
        ))
    }
    fn bodies(&mut self, file: FileId) -> Result<Arc<HirModule>, QueryError> {
        let l = self.lower(file)?;
        Ok(extract!(
            self.stage((Q::Hir, file), &[(Q::Lower, file)], |_| Ok(Value::Hir(
                l.hir.clone()
            )))?,
            Hir
        ))
    }
    /// Strict declaration query.
    pub fn item_tree(&mut self, file: FileId) -> Result<Arc<ItemTree>, QueryError> {
        self.request(|db| db.items(file))
    }
    /// Strict typed body query.
    pub fn lower_hir(&mut self, file: FileId) -> Result<Arc<HirModule>, QueryError> {
        self.request(|db| db.bodies(file))
    }
    /// Locations always come from the current lowering.
    pub fn source_map(&mut self, file: FileId) -> Result<Arc<SourceMap>, QueryError> {
        self.request(|db| Ok(db.lower(file)?.source_map.clone()))
    }
    /// File-bound snapshot pairing `file` with its consistent `ItemTree`, `HirModule`, and `SourceMap`.
    pub fn module_snapshot(&mut self, file: FileId) -> Result<hir::ModuleSnapshot, QueryError> {
        self.request(|db| Ok(hir::ModuleSnapshot::new(file, db.lower(file)?)))
    }
    /// Resolve an owner-qualified record in its owning file's current revision,
    /// rejecting crossed files, removed declarations, and stale body revisions.
    pub fn resolve_qualified<T: hir::BodyRecord + Copy>(
        &mut self,
        key: hir::OwnerQualified<T>,
    ) -> Result<Option<T>, QueryError> {
        self.request(|db| {
            let snap = hir::ModuleSnapshot::new(key.owner.file, db.lower(key.owner.file)?);
            Ok(snap.resolve(key).copied())
        })
    }
    /// Resolve the current source span of an owner-qualified record in its owning file,
    /// tracking declaration shifts across insertions and rejecting stale or foreign handles.
    pub fn resolve_range<T: hir::Mapped + hir::BodyRecord>(
        &mut self,
        key: hir::OwnerQualified<T>,
    ) -> Result<Option<fret_syntax::TextRange>, QueryError> {
        self.request(|db| {
            let snap = hir::ModuleSnapshot::new(key.owner.file, db.lower(key.owner.file)?);
            Ok(snap.range(key))
        })
    }
    /// External interface including transitive contract dependencies.
    pub fn interface_hash(&mut self, file: FileId) -> Result<InterfaceHash, QueryError> {
        self.request(|db| {
            if let Some(value) = db.current((Q::InterfaceHash, file)) {
                return Ok(extract!(value, Interface));
            }
            let resolved = db.resolve(file)?;
            Ok(extract!(
                db.stage((Q::InterfaceHash, file), &[(Q::Imports, file)], |_| Ok(
                    Value::Interface(resolved.external())
                ))?,
                Interface
            ))
        })
    }
    /// Summary including private local changes and selected imported contracts.
    pub fn module_summary(&mut self, file: FileId) -> Result<Arc<ModuleSummary>, QueryError> {
        self.request(|db| {
            if let Some(v) = db.current((Q::ModuleSummary, file)) {
                return Ok(extract!(v, Summary));
            }
            let r = db.resolve(file)?;
            let hir = db.bodies(file)?;
            Ok(extract!(
                db.stage(
                    (Q::ModuleSummary, file),
                    &[(Q::Imports, file), (Q::Hir, file)],
                    |_| Ok(Value::Summary(Arc::new(ModuleSummary {
                        interface: r.external(),
                        package_surface: r.package(),
                        imports: r.direct.clone(),
                        nodes: hir.bodies().iter().map(|b| b.as_ref().nodes().len()).sum(),
                        contents: hir
                            .bodies()
                            .iter()
                            .map(|b| b.as_ref().fingerprint())
                            .collect()
                    })))
                )?,
                Summary
            ))
        })
    }
    fn package(&self, f: FileId) -> PackageId {
        self.manifests
            .get(&f)
            .map_or(PackageId::default(), Manifest::package)
    }
    fn resolve(&mut self, root: FileId) -> Result<Arc<Resolved>, QueryError> {
        enum Task {
            Visit(FileId),
            Finish(FileId, Arc<ItemTree>, Arc<[FileId]>),
        }
        let mut done = BTreeMap::new();
        let mut active = BTreeMap::new();
        let mut path = Vec::new();
        let mut work = vec![Task::Visit(root)];
        while let Some(task) = work.pop() {
            match task {
                Task::Visit(f) => {
                    if done.contains_key(&f) {
                        continue;
                    }
                    if let Some(v) = self.current((Q::Imports, f)) {
                        done.insert(f, extract!(v, Resolved));
                        continue;
                    }
                    if let Some(&start) = active.get(&f) {
                        path.push((Q::Imports, f));
                        return Err(QueryError::Cycle(path[start..].to_vec()));
                    }
                    active.insert(f, path.len());
                    path.push((Q::Imports, f));
                    let tree = self.items(f)?;
                    let edges = tree
                        .imports()
                        .map(|(_, p)| {
                            self.manifests
                                .get(&f)
                                .and_then(|m| m.paths.get(p))
                                .copied()
                                .ok_or_else(|| QueryError::MissingImport(f, p.to_owned()))
                        })
                        .collect::<Result<Arc<[_]>, _>>()?;
                    let targets = extract!(
                        self.stage((Q::Manifest, f), &[(Q::ItemTree, f)], |_| Ok(
                            Value::Bindings(edges)
                        ))?,
                        Bindings
                    );
                    work.push(Task::Finish(f, tree, targets.clone()));
                    work.extend(targets.iter().rev().copied().map(Task::Visit));
                }
                Task::Finish(f, tree, targets) => {
                    active.remove(&f);
                    path.pop();
                    let mut reads = vec![(Q::Manifest, f), (Q::ItemTree, f)];
                    let mut selected = Selection::new(f, self.package(f));
                    let evaluated: BTreeSet<_> = tree
                        .items()
                        .iter()
                        .flat_map(|(_, h)| tree.references(h.inputs.value_references))
                        .filter_map(|(name, value)| {
                            (value == hir::ReferenceKind::Evaluation).then_some(name)
                        })
                        .collect();
                    for ((id, _), &dep) in tree.imports().zip(targets.iter()) {
                        reads.push((Q::Imports, dep));
                        let upstream = done.get(&dep).ok_or(QueryError::InconsistentValue)?;
                        selected.add(&tree, id, dep, upstream, &evaluated)?;
                    }
                    let selected = extract!(
                        self.stage((Q::Selection, f), &reads, |_| Ok(Value::Selected(
                            Arc::new(selected)
                        )))?,
                        Selected
                    );
                    let resolved = extract!(
                        self.stage(
                            (Q::Imports, f),
                            &[(Q::Selection, f), (Q::ItemTree, f)],
                            |_| Ok(Value::Resolved(Arc::new(Resolved::build(
                                f, &tree, &selected
                            ))))
                        )?,
                        Resolved
                    );
                    self.stage((Q::InterfaceHash, f), &[(Q::Imports, f)], |_| {
                        Ok(Value::Interface(resolved.external()))
                    })?;
                    done.insert(f, resolved);
                }
            }
        }
        done.remove(&root).ok_or(QueryError::InconsistentValue)
    }
}
