//! Bounded component import discovery for unresolved node diagnostics.

use super::*;

const MAX_ENTRIES: usize = 2048;
const MAX_DEPTH: usize = 24;
// Aggregate discovery budget for optional suggestions on an unresolved name.
const MAX_SUGGESTION_SOURCE_BYTES: usize = 8 * 1024 * 1024;

type Sources = BTreeMap<String, ast::Module>;

#[derive(Default)]
pub(crate) struct ImportSuggestions {
    sources: BTreeMap<usize, Option<Sources>>,
}

pub(crate) struct TagSuggestion {
    pub(crate) detail: String,
    pub(crate) edit: Option<String>,
}

impl ImportSuggestions {
    pub(crate) fn suggest(
        &mut self,
        fs: &dyn PackageFs,
        program: &LinkedProgram,
        from: usize,
        authored: &str,
    ) -> Option<TagSuggestion> {
        let module = &program.modules[from];
        let scope = &program.scopes[from];
        if authored.contains("::") || scope.contains_key(authored) {
            return None;
        }

        let visible = scope
            .iter()
            .filter(|(_, binding)| is_component(binding))
            .map(|(name, _)| name.as_str());
        let local_typos: Vec<_> = visible.filter(|name| one_edit(authored, name)).collect();
        let source_root = join_path(&program.packages[module.package].root, "src");
        let source_dir = under(&module.path, &source_root).and_then(parent_path);
        let mut matches = BTreeSet::<(bool, String, String)>::new();
        let mut add = |name: &str, path: &str| {
            if !scope.contains_key(name) && (name == authored || one_edit(authored, name)) {
                matches.insert((name != authored, name.to_owned(), path.to_owned()));
            }
        };
        let blocked = import_ancestors(program, from);
        if let Some(source_dir) = source_dir {
            let mut linked_paths = BTreeSet::new();
            for (id, candidate) in program.modules.iter().enumerate() {
                if candidate.package != module.package {
                    continue;
                }
                linked_paths.insert(candidate.path.as_str());
                if !blocked.contains(&id)
                    && let Some(relative) = under(&candidate.path, &source_root)
                {
                    let path = relative_import(source_dir, relative);
                    for (name, binding) in &program.scopes[id] {
                        if binding.visibility >= Visibility::Package && is_component(binding) {
                            add(name, &path);
                        }
                    }
                }
            }
            let Some(sources) = self
                .sources
                .entry(module.package)
                .or_insert_with(|| scan_sources(fs, &source_root, &linked_paths))
            else {
                return spelling_suggestion(&local_typos);
            };
            let linked: BTreeMap<_, _> = program
                .modules
                .iter()
                .enumerate()
                .filter(|(_, candidate)| candidate.package == module.package)
                .map(|(id, candidate)| (candidate.path.as_str(), id))
                .collect();
            for (relative, candidate) in sources.iter() {
                let names: Vec<_> = candidate
                    .items()
                    .filter(|item| Visibility::of(item.syntax()) >= Visibility::Package)
                    .flat_map(|item| exported_names(item.syntax()))
                    .filter(|name| name == authored || one_edit(authored, name))
                    .collect();
                if names.is_empty()
                    || !can_import_source(fs, program, from, sources, &linked, &blocked, relative)
                {
                    continue;
                }
                for name in names {
                    add(&name, &relative_import(source_dir, relative));
                }
            }
        }
        let package = module.package;
        let dependencies = &program.dependencies[package];
        let target = program.packages[package]
            .target
            .map(|id| (&program.packages[id].manifest.name, id))
            .filter(|(name, _)| !dependencies.contains_key(*name));
        for (name, id) in dependencies
            .iter()
            .map(|(name, &id)| (name, id))
            .chain(target)
        {
            for (key, &facade) in &program.facades[id] {
                if blocked.contains(&facade) {
                    continue;
                }
                let path = if key == "." {
                    name.clone()
                } else {
                    join_path(name, key.trim_start_matches("./"))
                };
                for (export, symbol) in program.module_exports(facade) {
                    if symbol.node.kind() == K::Component {
                        add(export, &path);
                    }
                }
            }
        }

        let exact = matches.first().is_some_and(|(typo, ..)| !typo);
        if !exact && !local_typos.is_empty() {
            return spelling_suggestion(&local_typos);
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
        if exact {
            Some(TagSuggestion {
                detail: "; component is available through an import".into(),
                edit: Some(import),
            })
        } else {
            Some(TagSuggestion {
                detail: format!("; did you mean `{name}`?"),
                edit: Some(format!(
                    "replace `{authored}` with `{name}` and add `{import}`"
                )),
            })
        }
    }
}

fn is_component(binding: &Binding) -> bool {
    matches!(&binding.value, BindingValue::Symbol(symbol) if symbol.node.kind() == K::Component)
}

fn exported_names(node: &SyntaxNode) -> Vec<String> {
    // An unlinked named re-export can also be a possible source of the name.
    if node.kind() == K::Component {
        declaration_names(node)
    } else if node.kind() == K::Reexport {
        ast::child::<ast::ImportList>(node).map_or_else(Vec::new, |list| {
            list.items()
                .filter_map(|name| name.alias().or_else(|| name.name()))
                .map(|name| name_text(&name))
                .collect()
        })
    } else {
        Vec::new()
    }
}

fn scan_sources(fs: &dyn PackageFs, root: &str, linked: &BTreeSet<&str>) -> Option<Sources> {
    let mut sources = BTreeMap::new();
    let mut remaining_entries = MAX_ENTRIES;
    let mut remaining_bytes = MAX_SUGGESTION_SOURCE_BYTES;
    let mut pending = vec![(String::new(), fs.list_import_dir(root)?, 0)];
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
            if relative.ends_with(".fret") && !linked.contains(path.as_str()) {
                let bytes = fs.source_bytes(&path)?;
                remaining_bytes = remaining_bytes.checked_sub(bytes.len())?;
                let Ok(text) = std::str::from_utf8(&bytes) else {
                    continue;
                };
                let (parsed, diagnostics) =
                    crate::CompiledPackageCache::shared_default().parse_module(&path, text);
                if diagnostics.is_empty()
                    && let Some(module) = ast::Module::cast(parsed.root())
                {
                    sources.insert(relative, module);
                }
            } else if !linked.contains(path.as_str())
                && let Some(children) = fs.list_import_dir(&path)
            {
                if depth >= MAX_DEPTH {
                    return None;
                }
                pending.push((relative, children, depth + 1));
            }
        }
    }
    Some(sources)
}

fn import_ancestors(program: &LinkedProgram, from: usize) -> BTreeSet<usize> {
    let mut reverse = vec![Vec::new(); program.modules.len()];
    for (id, imports) in program.imports.iter().enumerate() {
        for edge in imports {
            reverse[edge.module].push(id);
        }
    }
    let mut blocked = BTreeSet::new();
    let mut pending = vec![from];
    while let Some(id) = pending.pop() {
        if blocked.insert(id) {
            pending.extend(&reverse[id]);
        }
    }
    blocked
}

fn can_import_source(
    fs: &dyn PackageFs,
    program: &LinkedProgram,
    from: usize,
    sources: &Sources,
    linked: &BTreeMap<&str, usize>,
    blocked: &BTreeSet<usize>,
    source: &str,
) -> bool {
    let package = program.modules[from].package;
    let root = join_path(&program.packages[package].root, "src");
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
        let Some(module) = sources.get(&relative) else {
            return false;
        };
        let directory = parent_path(&relative).unwrap_or_default().to_owned();
        pending.push((relative, true));
        for statement in module.items() {
            let node = statement.syntax();
            if !matches!(node.kind(), K::Import | K::Reexport) {
                continue;
            }
            let Some(path) = import_path(node).filter(|path| valid_path(path)) else {
                return false;
            };
            if path.starts_with("./") || path.starts_with("../") {
                let Ok(relative) = normalize_contained_path(fs, &root, &directory, &path) else {
                    return false;
                };
                let Some(absolute) = relative_path(fs, &join_path(&root, &directory), &path) else {
                    return false;
                };
                if let Some(&id) = linked.get(absolute.as_str()) {
                    if blocked.contains(&id) {
                        return false;
                    }
                } else {
                    pending.push((relative, false));
                }
            } else if dependency_facade(program, package, &path)
                .is_none_or(|id| blocked.contains(&id))
            {
                return false;
            }
        }
    }
    true
}

fn dependency_facade(program: &LinkedProgram, package: usize, path: &str) -> Option<usize> {
    let (name, subpath) = split_import_path(path)?;
    let target = program.packages[package]
        .target
        .filter(|&id| program.packages[id].manifest.name == name);
    let dependency = program.dependencies[package]
        .get(name)
        .copied()
        .or(target)?;
    program.exported_module(dependency, &subpath)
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
