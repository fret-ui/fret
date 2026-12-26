//! Name-level signature and evaluation projections, before type checking.
use super::*;
use hir::{
    ImportSelection, ItemId, OwnerId,
    ReferenceKind::{self, Evaluation, Signature},
    Visibility,
};
use std::hash::{Hash, Hasher};

type Surface = BTreeMap<String, Binding>;
fn fingerprint(value: impl Hash) -> InterfaceHash {
    let mut h = rustc_hash::FxHasher::default();
    value.hash(&mut h);
    InterfaceHash(h.finish())
}

// Forwarding never changes the defining owner. A namespace is a projection
// of its members including their original packages, even across many hops.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Binding {
    origin: OwnerId,
    package: PackageId,
    signature: InterfaceHash,
    implementation: InterfaceHash,
    members: Option<Arc<Surface>>,
}
impl Binding {
    fn read(&self, kind: ReferenceKind, caller: PackageId) -> InterfaceHash {
        fingerprint((
            self.origin,
            self.package,
            self.package != caller,
            self.signature,
            (kind == Evaluation).then_some(self.implementation),
        ))
    }
}
fn signatures(names: &Surface, caller: PackageId) -> InterfaceHash {
    let mut h = rustc_hash::FxHasher::default();
    for (name, b) in names {
        (name, b.read(Signature, caller)).hash(&mut h);
    }
    InterfaceHash(h.finish())
}
fn has_evaluated_prefix(prefix: &str, evaluated: &BTreeSet<&str>) -> bool {
    if evaluated.contains(prefix) {
        return true;
    }
    let mut needle = String::with_capacity(prefix.len() + 2);
    needle.push_str(prefix);
    needle.push_str("::");
    evaluated
        .range(needle.as_str()..)
        .next()
        .is_some_and(|p| p.starts_with(needle.as_str()))
}
fn prune_local(binding: &Binding, prefix: &str, evaluated: &BTreeSet<&str>) -> Binding {
    if let Some(members) = binding.members.as_deref() {
        let pruned: Surface = members
            .iter()
            .map(|(name, child)| {
                let mut child_prefix = String::with_capacity(prefix.len() + 2 + name.len());
                child_prefix.push_str(prefix);
                child_prefix.push_str("::");
                child_prefix.push_str(name);
                (name.clone(), prune_local(child, &child_prefix, evaluated))
            })
            .collect();
        Binding {
            origin: binding.origin,
            package: binding.package,
            signature: binding.signature,
            implementation: binding.signature,
            members: Some(Arc::new(pruned)),
        }
    } else {
        let mut out = binding.clone();
        if !has_evaluated_prefix(prefix, evaluated) {
            out.implementation = out.signature;
        }
        out
    }
}
fn lookup_binding<'a>(imports: &'a Surface, path: &str) -> Option<&'a Binding> {
    let mut segments = path.split("::");
    let first = segments.next()?;
    let mut current = imports.get(first)?;
    for seg in segments {
        let Some(members) = current.members.as_deref() else {
            return Some(current);
        };
        let Some(next) = members.get(seg) else {
            return Some(current);
        };
        current = next;
    }
    Some(current)
}
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Selection {
    local: Surface,
    external: Surface,
    package: Surface,
    direct: Vec<(FileId, InterfaceHash)>,
    caller: PackageId,
    file: FileId,
}
impl Selection {
    pub fn new(file: FileId, caller: PackageId) -> Self {
        Self {
            file,
            caller,
            ..Self::default()
        }
    }
    pub fn add(
        &mut self,
        tree: &ItemTree,
        id: ItemId,
        dep: FileId,
        target: &Resolved,
        evaluated: &BTreeSet<&str>,
    ) -> Result<(), QueryError> {
        let invalid = QueryError::InconsistentValue;
        let header = tree.items().get(id).ok_or(invalid.clone())?;
        let same_package = self.caller == target.owner;
        let readable = if same_package {
            &target.package
        } else {
            &target.external
        };
        let public = header.visibility == Visibility::Public;
        let spec = tree.import(id).ok_or(invalid.clone())?;
        let mut selected = Surface::new();
        match spec.selection {
            ImportSelection::All => {
                // A bare re-export forwards only names meeting both boundaries.
                for (name, local) in readable {
                    if public {
                        let Some(external) = target.external.get(name) else {
                            continue;
                        };
                        self.external.insert(name.clone(), external.clone());
                    }
                    selected.insert(name.clone(), local.clone());
                }
            }
            ImportSelection::Selective | ImportSelection::Namespace => {
                for binder in tree.binders(id).ok_or(invalid.clone())? {
                    let local = tree.text(binder.name).ok_or(invalid.clone())?;
                    if let Some(name) = binder.imported.and_then(|s| tree.text(s)) {
                        if header.visibility != Visibility::Private {
                            let required = if public { &target.external } else { readable };
                            if !required.contains_key(name) {
                                return Err(QueryError::Visibility {
                                    file: dep,
                                    name: name.into(),
                                });
                            }
                        }
                        if let Some(binding) = readable.get(name) {
                            selected.insert(local.into(), binding.clone());
                        }
                        if public && let Some(binding) = target.external.get(name) {
                            self.external.insert(local.into(), binding.clone());
                        }
                    } else {
                        // The alias belongs to the importing declaration. Preserve the
                        // target identity and each layer's permitted member origins.
                        let namespace = |members: &Surface| {
                            let sig =
                                fingerprint((dep, target.owner, signatures(members, self.caller)));
                            Binding {
                                origin: OwnerId::new(self.file, header.key),
                                package: self.caller,
                                signature: sig,
                                implementation: sig,
                                members: Some(Arc::new(members.clone())),
                            }
                        };
                        selected.insert(local.into(), namespace(readable));
                        if public {
                            self.external
                                .insert(local.into(), namespace(&target.external));
                        }
                    }
                }
            }
        }
        self.direct.push((
            dep,
            fingerprint((same_package, signatures(&selected, self.caller))),
        ));
        if header.visibility != Visibility::Private {
            self.package.extend(selected.clone());
        }
        // A signature-only reader must not observe changes to unrelated function bodies.
        for (name, binding) in selected {
            let local_binding = prune_local(&binding, &name, evaluated);
            self.local.insert(name, local_binding);
        }
        Ok(())
    }
}
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Resolved {
    external: Surface,
    package: Surface,
    owner: PackageId,
    pub direct: Arc<[(FileId, InterfaceHash)]>,
}
impl Resolved {
    pub fn external(&self) -> InterfaceHash {
        signatures(&self.external, self.owner)
    }
    pub fn package(&self) -> InterfaceHash {
        signatures(&self.package, self.owner)
    }
    pub fn build(file: FileId, tree: &ItemTree, imports: &Selection) -> Self {
        let mut result = Self {
            external: imports.external.clone(),
            package: imports.package.clone(),
            owner: imports.caller,
            direct: imports.direct.clone().into(),
        };
        let mut local = BTreeMap::new();
        for (id, h) in tree.items().iter().filter(|(_, h)| h.import.is_none()) {
            for b in tree.binders(id).into_iter().flatten() {
                if let Some(name) = tree.text(b.name) {
                    local.insert(name, h);
                }
            }
        }
        let memo = project(file, tree, imports, &local);
        for (&name, h) in &local {
            if h.visibility == Visibility::Private {
                continue;
            }
            let b = Binding {
                origin: OwnerId::new(file, h.key),
                package: imports.caller,
                signature: memo[&(name, Signature)],
                implementation: memo[&(name, Evaluation)],
                members: None,
            };
            result.package.insert(name.into(), b.clone());
            if h.visibility == Visibility::Public {
                result.external.insert(name.into(), b);
            }
        }
        result
    }
}

type Read<'a> = (&'a str, ReferenceKind);

// A recursive type or helper must depend on the rest of its own component,
// without pulling unrelated values into the hash. Kosaraju's two iterative
// passes visit each reachable signature and implementation at most once per
// pass. The final fold reuses the component digest at every incoming edge.
fn project<'a>(
    file: FileId,
    tree: &'a ItemTree,
    imports: &Selection,
    local: &BTreeMap<&'a str, &hir::ItemHeader>,
) -> BTreeMap<Read<'a>, InterfaceHash> {
    let edges = |(name, kind): Read<'a>| {
        let inputs = local[name].inputs;
        tree.references(match kind {
            Signature => inputs.references,
            Evaluation => inputs.value_references,
        })
    };
    let local_name = |path: &'a str| {
        let head = path.split("::").next().unwrap_or(path);
        local.contains_key(head).then_some(head)
    };
    let mut reverse: BTreeMap<Read, Vec<Read>> = BTreeMap::new();
    let mut order = Vec::new();
    let mut visited = BTreeSet::new();
    let mut work = Vec::new();
    for (&name, h) in local {
        if h.visibility == Visibility::Private {
            continue;
        }
        work.extend([((name, Evaluation), false), ((name, Signature), false)]);
        while let Some((key, finish)) = work.pop() {
            if finish {
                order.push(key);
            } else if visited.insert(key) {
                work.push((key, true));
                for (target, projection) in edges(key) {
                    if let Some(head) = local_name(target) {
                        let dep = (head, projection);
                        reverse.entry(dep).or_default().push(key);
                        work.push((dep, false));
                    }
                }
            }
        }
    }
    let mut components = Vec::new();
    let mut members = Vec::new();
    let mut stack = Vec::new();
    for key in order.into_iter().rev() {
        if !visited.remove(&key) {
            continue;
        }
        let start = members.len();
        stack.push(key);
        while let Some(node) = stack.pop() {
            members.push(node);
            if let Some(parents) = reverse.get(&node) {
                stack.extend(
                    parents
                        .iter()
                        .copied()
                        .filter(|parent| visited.remove(parent)),
                );
            }
        }
        members[start..].sort_unstable();
        components.push(start..members.len());
    }
    let mut memo = BTreeMap::new();
    for range in components.into_iter().rev() {
        let mut hasher = rustc_hash::FxHasher::default();
        let group = &members[range];
        for &key @ (name, kind) in group {
            let h = local[name];
            (
                file,
                key,
                h.key,
                h.inputs.contract,
                (kind == Evaluation).then_some(h.inputs.implementation),
            )
                .hash(&mut hasher);
            for dep @ (target, projection) in edges(key) {
                // Intra-component edges use their symbolic identity. All other
                // local dependencies have already been folded.
                if let Some(head) = local_name(target) {
                    let resolved = (head, projection);
                    (dep, memo.get(&resolved)).hash(&mut hasher);
                } else if let Some(b) = lookup_binding(&imports.local, target) {
                    (dep, b.read(projection, imports.caller)).hash(&mut hasher);
                }
            }
        }
        let digest = InterfaceHash(hasher.finish());
        for &key in group {
            memo.insert(key, digest);
        }
    }
    memo
}
