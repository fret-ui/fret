//! Bounded component import discovery for unresolved node diagnostics.
#![allow(dead_code)] // Wired into semantic diagnostics at Freeze A.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use super::{
    FileId, FrontendStatus, Inputs, PackageId, PackageSpec, QueryDb,
    library::{
        join_path, parent_path, relative_path, resolve_package_import, resolve_relative_import,
        valid_path,
    },
};
use crate::{
    PackageFs,
    hir::{ItemKind, ItemTree},
    sema::ResolvedBinding,
};

const MAX_ENTRIES: usize = 2048;
const MAX_DEPTH: usize = 24;
const MAX_SOURCE_BYTES: usize = 8 * 1024 * 1024;
type Sources = BTreeMap<String, Arc<ItemTree>>;

#[derive(Default)]
pub(crate) struct ImportSuggestions {
    sources: BTreeMap<PackageId, Option<Sources>>,
}

pub(crate) struct TagSuggestion {
    pub(crate) detail: String,
    pub(crate) edit: Option<String>,
}

impl ImportSuggestions {
    pub(crate) fn suggest(
        &mut self,
        fs: &dyn PackageFs,
        db: &mut QueryDb,
        inputs: &Inputs,
        from: FileId,
        authored: &str,
    ) -> Option<TagSuggestion> {
        let scope = inputs.scopes.get(&from)?;
        let spec = inputs.specs.get(&scope.package)?;
        if authored.contains("::") || scope.local.contains_key(authored) {
            return None;
        }
        let local_typos: Vec<_> = scope
            .local
            .iter()
            .filter(|(name, binding)| is_component(binding) && one_edit(authored, name))
            .map(|(name, _)| name.as_str())
            .collect();
        let mut matches = BTreeSet::new();
        let mut add = |name: &str, path: &str| {
            if !scope.local.contains_key(name) && (name == authored || one_edit(authored, name)) {
                matches.insert((name != authored, name.to_owned(), path.to_owned()));
            }
        };
        let blocked = import_ancestors(inputs, from);
        let source_root = join_path(&spec.root, "src");
        if let Some(source_dir) = inputs
            .paths
            .get(&from)
            .and_then(|path| under(path, &source_root))
            .and_then(parent_path)
        {
            let linked: BTreeMap<_, _> = spec
                .files
                .iter()
                .map(|(&id, path)| (path.as_str(), id))
                .collect();
            for (&id, path) in &spec.files {
                if !blocked.contains(&id)
                    && let Some(relative) = under(path, &source_root)
                    && let Some(candidate) = inputs
                        .scopes
                        .get(&id)
                        .cloned()
                        .or_else(|| db.module_scope(id).ok())
                {
                    let path = relative_import(source_dir, relative);
                    for (name, binding) in &candidate.package_surface {
                        if is_component(binding) {
                            add(name, &path);
                        }
                    }
                }
            }
            let Some(sources) = self
                .sources
                .entry(scope.package)
                .or_insert_with(|| scan_sources(fs, &source_root, &linked))
            else {
                return spelling_suggestion(&local_typos);
            };
            for (relative, tree) in sources.iter() {
                let names = tree
                    .package_surface()
                    .filter(|(_, header)| {
                        matches!(header.key.kind, ItemKind::Component | ItemKind::Reexport)
                    })
                    .flat_map(|(id, _)| tree.binders(id).unwrap_or_default())
                    .filter_map(|binder| tree.text(binder.name))
                    .filter(|name| *name == authored || one_edit(authored, name));
                let mut names = names.peekable();
                if names.peek().is_some()
                    && can_import_source(fs, inputs, spec, &linked, &blocked, sources, relative)
                {
                    let path = relative_import(source_dir, relative);
                    for name in names {
                        add(name, &path);
                    }
                }
            }
        }
        let target = spec
            .mod_target
            .and_then(|id| inputs.specs.get(&id))
            .filter(|target| !spec.dependencies.contains_key(&target.name));
        for dependency in spec
            .dependencies
            .values()
            .filter_map(|id| inputs.specs.get(id))
            .chain(target)
        {
            for (key, &facade) in &dependency.exports {
                if blocked.contains(&facade) {
                    continue;
                }
                let Some(scope) = inputs
                    .scopes
                    .get(&facade)
                    .cloned()
                    .or_else(|| db.module_scope(facade).ok())
                else {
                    continue;
                };
                let path = if key == "." {
                    dependency.name.clone()
                } else {
                    join_path(&dependency.name, key.trim_start_matches("./"))
                };
                for (name, binding) in &scope.public_surface {
                    if is_component(binding) {
                        add(name, &path);
                    }
                }
            }
        }
        rank_matches(authored, &local_typos, matches)
    }
}

fn scan_sources(
    fs: &dyn PackageFs,
    root: &str,
    linked: &BTreeMap<&str, FileId>,
) -> Option<Sources> {
    let mut sources = BTreeMap::new();
    let mut remaining_entries = MAX_ENTRIES;
    let mut remaining_bytes = MAX_SOURCE_BYTES;
    let mut pending = vec![(String::new(), fs.list_import_dir(root)?, 0)];
    let mut db = QueryDb::new(4);
    let file = FileId::new(0);
    while let Some((directory, mut entries, depth)) = pending.pop() {
        remaining_entries = remaining_entries.checked_sub(entries.len())?;
        entries.sort_unstable();
        entries.dedup();
        for entry in entries {
            if entry.is_empty() || matches!(entry.as_str(), "." | "..") || entry.contains('/') {
                return None;
            }
            let relative = join_path(&directory, &entry);
            let Some(path) = relative_path(fs, root, &relative) else {
                continue;
            };
            if linked.contains_key(path.as_str()) {
                continue;
            }
            if relative.ends_with(".fret") {
                let bytes = fs.source_bytes(&path)?;
                remaining_bytes = remaining_bytes.checked_sub(bytes.len())?;
                let Ok(source) = std::str::from_utf8(&bytes) else {
                    continue;
                };
                db.set_source(file, Arc::from(source));
                if db.frontend_status(file).ok() == Some(FrontendStatus::Valid)
                    && let Ok(tree) = db.item_tree(file)
                {
                    sources.insert(relative, tree);
                }
            } else if let Some(children) = fs.list_import_dir(&path) {
                if depth >= MAX_DEPTH {
                    return None;
                }
                pending.push((relative, children, depth + 1));
            }
        }
    }
    Some(sources)
}

fn import_ancestors(inputs: &Inputs, from: FileId) -> BTreeSet<FileId> {
    let mut reverse = BTreeMap::<_, Vec<_>>::new();
    for (&file, scope) in &inputs.scopes {
        for &target in scope.direct_imports.values() {
            reverse.entry(target).or_default().push(file);
        }
    }
    let mut blocked = BTreeSet::new();
    let mut pending = vec![from];
    while let Some(file) = pending.pop() {
        if blocked.insert(file)
            && let Some(importers) = reverse.get(&file)
        {
            pending.extend(importers);
        }
    }
    blocked
}

fn can_import_source(
    fs: &dyn PackageFs,
    inputs: &Inputs,
    spec: &PackageSpec,
    linked: &BTreeMap<&str, FileId>,
    blocked: &BTreeSet<FileId>,
    sources: &Sources,
    source: &str,
) -> bool {
    let root = join_path(&spec.root, "src");
    let mut finished = BTreeSet::new();
    let mut active = BTreeSet::new();
    let mut pending = vec![(source.to_owned(), false)];
    while let Some((relative, finish)) = pending.pop() {
        if finished.contains(&relative) {
            continue;
        }
        if finish {
            active.remove(&relative);
            finished.insert(relative);
            continue;
        }
        if !active.insert(relative.clone()) {
            return false;
        }
        let Some(tree) = sources.get(&relative) else {
            return false;
        };
        let from = join_path(&root, &relative);
        pending.push((relative, true));
        for (_, path) in tree.imports() {
            if !valid_path(path) || path.starts_with('/') {
                return false;
            }
            if path.starts_with("./") || path.starts_with("../") {
                let Some(relative) = resolve_relative_import(fs, &spec.root, &from, path) else {
                    return false;
                };
                let absolute = join_path(&spec.root, &relative);
                if let Some(id) = linked.get(absolute.as_str()) {
                    if blocked.contains(id) {
                        return false;
                    }
                } else if let Some(relative) = relative.strip_prefix("src/") {
                    pending.push((relative.to_owned(), false));
                }
            } else if resolve_package_import(spec, path, |id| inputs.specs.get(&id))
                .map_or(true, |id| blocked.contains(&id))
            {
                return false;
            }
        }
    }
    true
}

fn is_component(binding: &ResolvedBinding) -> bool {
    matches!(binding, ResolvedBinding::Symbol(symbol) if symbol.kind == ItemKind::Component)
}
fn under<'a>(path: &'a str, directory: &str) -> Option<&'a str> {
    path.strip_prefix(directory)?.strip_prefix('/')
}

fn relative_import(directory: &str, target: &str) -> String {
    let mut from = directory
        .split('/')
        .filter(|part| !part.is_empty())
        .peekable();
    let mut to = target.split('/').peekable();
    while from.peek().is_some() && from.peek() == to.peek() {
        from.next();
        to.next();
    }
    let prefix = "../".repeat(from.count());
    let prefix = if prefix.is_empty() { "./" } else { &prefix };
    format!("{prefix}{}", to.collect::<Vec<_>>().join("/"))
}

fn import_statement(name: &str, path: &str) -> String {
    format!("import {{ {name} }} from \"{}\"", path.replace('"', "\\\""))
}

fn spelling_suggestion(candidates: &[&str]) -> Option<TagSuggestion> {
    let [name] = candidates else {
        return None;
    };
    Some(TagSuggestion {
        detail: format!("; did you mean `{name}`?"),
        edit: Some(format!("replace with `{name}`")),
    })
}

fn one_edit(left: &str, right: &str) -> bool {
    let (left, right) = (left.as_bytes(), right.as_bytes());
    let prefix = left.iter().zip(right).take_while(|(a, b)| a == b).count();
    let (left, right) = (&left[prefix..], &right[prefix..]);
    match left.len().cmp(&right.len()) {
        std::cmp::Ordering::Less => right.get(1..) == Some(left),
        std::cmp::Ordering::Greater => left.get(1..) == Some(right),
        std::cmp::Ordering::Equal => {
            !left.is_empty()
                && (left[1..] == right[1..]
                    || left.len() >= 2
                        && left[0] == right[1]
                        && left[1] == right[0]
                        && left[2..] == right[2..])
        }
    }
}

fn rank_matches(
    authored: &str,
    local_typos: &[&str],
    matches: BTreeSet<(bool, String, String)>,
) -> Option<TagSuggestion> {
    let exact = matches.first().is_some_and(|(typo, ..)| !typo);
    if !exact && !local_typos.is_empty() {
        return spelling_suggestion(local_typos);
    }
    let mut candidates = matches.into_iter().take_while(|(typo, ..)| *typo != exact);
    let (_, name, path) = candidates.next()?;
    let import = import_statement(&name, &path);
    if let Some((_, other, path)) = candidates.next() {
        let alternative = import_statement(&other, &path);
        let suffix = if candidates.next().is_some() {
            ", …"
        } else {
            ""
        };
        return Some(TagSuggestion {
            detail: format!("; matching imports: `{import}`, `{alternative}`{suffix}"),
            edit: None,
        });
    }
    Some(if exact {
        TagSuggestion {
            detail: "; component is available through an import".into(),
            edit: Some(import),
        }
    } else {
        TagSuggestion {
            detail: format!("; did you mean `{name}`?"),
            edit: Some(format!(
                "replace `{authored}` with `{name}` and add `{import}`"
            )),
        }
    })
}
