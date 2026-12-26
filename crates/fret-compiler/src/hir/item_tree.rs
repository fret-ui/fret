use super::{Arena, Handle, Slice};

/// Kinds of declarations that can introduce an item in a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum ItemKind {
    /// component declaration.
    Component,
    /// skin declaration.
    Skin,
    /// tokens declaration.
    Tokens,
    /// theme declaration.
    Theme,
    /// struct declaration.
    Struct,
    /// enum declaration.
    Enum,
    /// type alias declaration.
    TypeAlias,
    /// const declaration.
    Const,
    /// context declaration.
    Context,
    /// fn declaration.
    Fn,
    /// bus declaration.
    Bus,
    /// extern declaration.
    Extern,
    /// action declaration.
    Action,
    /// keyframes declaration.
    Keyframes,
    /// keymap declaration.
    Keymap,
    /// mod override declaration.
    ModOverride,

    /// state declaration.
    State,
    /// computed declaration.
    Computed,
    /// pure alias declaration.
    PureAlias,
    /// import declaration.
    Import,
    /// reexport declaration.
    Reexport,
    /// directive declaration.
    Directive,
    /// error declaration.
    Error,
}
/// Export boundary of a declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Visibility {
    /// File-local.
    Private,
    /// Visible within this package.
    Package,
    /// Visible to dependents.
    Public,
}
/// Syntax-local, deliberately independent of name resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub struct LocalDeclFingerprint(pub u64);
/// A stable kind/name pair and the ordinal among identical binders only.
/// Item key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct ItemKey {
    /// Kind.
    pub kind: ItemKind,
    /// Canonical name.
    pub canonical_name: u64,
    /// Disambiguator.
    pub disambiguator: u32,
}

/// Stable within a file across insertions of independent declarations.
pub type LocalDefId = ItemKey;
/// File-local position for dense indexing.
pub type ItemId = Handle<ItemHeader>;
/// Decl binder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct DeclBinder {
    /// Name.
    pub name: Slice<u8>,
    /// Imported.
    pub imported: Option<Slice<u8>>,
}

/// Import selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImportSelection {
    /// All.
    All,
    /// Namespace.
    Namespace,
    /// Selective.
    Selective,
}

/// Import spec.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ImportSpec {
    /// Path.
    pub path: Slice<u8>,
    /// Selection.
    pub selection: ImportSelection,
}

/// Projection required by a dependency in a declaration or initializer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReferenceKind {
    /// Read type or structural information only.
    Signature,
    /// Evaluate a function or a value initializer.
    Evaluation,
}
impl ItemKind {
    // These declarations have an explicit result type and a separately
    // observable implementation when called from a constant or default.
    pub(super) fn evaluates(self) -> bool {
        matches!(self, Self::Fn | Self::Const)
    }
}

/// Names referenced by the public contract or a reachable value definition.
/// Type parameter numbering is local to the declaration and follows binder order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct InterfaceInputs {
    /// Number of authored flow roots before component expansion.
    pub flow_roots: u32,
    /// Flow-affecting structure before component call expansion. The referenced
    /// root callees contribute their own projections during import resolution.
    pub flow_shape: u64,
    /// Declared type parameter count.
    pub generic_arity: u32,
    /// Normalized contract with slot, event, part, and forwarded-root facts.
    pub contract: u64,
    /// References.
    pub references: Slice<u8>,
    /// Implementation.
    pub implementation: u64,
    /// Value references.
    pub value_references: Slice<u8>,
}

/// Item header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ItemHeader {
    /// Key.
    pub key: ItemKey,
    /// Visibility.
    pub visibility: Visibility,
    /// Binders.
    pub binders: Slice<DeclBinder>,
    /// Import.
    pub import: Option<Handle<ImportSpec>>,
    /// Local decl fingerprint.
    pub local_decl_fingerprint: LocalDeclFingerprint,
    /// Inputs.
    pub inputs: InterfaceInputs,
}

/// Structured headers and dependency names. No body-local symbol numbering escapes here.
#[derive(Debug, Default, PartialEq, Eq, Hash)]
pub struct ItemTree {
    pub(super) items: Arena<ItemHeader>,
    pub(super) names: Arena<u8>,
    pub(super) binders: Arena<DeclBinder>,
    pub(super) imports: Arena<ImportSpec>,
    pub(super) refs: Arena<u8>,
}
impl ItemTree {
    /// Declarations in lexical order.
    pub fn items(&self) -> &Arena<ItemHeader> {
        &self.items
    }
    /// Resolve a stable declaration identity to its current dense item index.
    pub fn item_id(&self, local: LocalDefId) -> Option<ItemId> {
        self.items
            .iter()
            .find_map(|(id, h)| (h.key == local).then_some(id))
    }
    /// Resolve a name in this tree.
    pub fn text(&self, s: Slice<u8>) -> Option<&str> {
        std::str::from_utf8(self.names.slice(s)?).ok()
    }
    /// Primary binder.
    pub fn name(&self, id: ItemId) -> Option<&str> {
        self.text(self.binders(id)?.first()?.name)
    }
    /// All names introduced by an item.
    pub fn binders(&self, id: ItemId) -> Option<&[DeclBinder]> {
        self.binders.slice(self.items.get(id)?.binders)
    }
    /// Reference edges in first-use order. Value reads include evaluated calls.
    pub fn references(&self, r: Slice<u8>) -> impl Iterator<Item = (&str, ReferenceKind)> {
        // The projection byte precedes a NUL-terminated identifier.
        self.refs
            .slice(r)
            .unwrap_or_default()
            .split(|&c| c == 0)
            .filter_map(|bytes| {
                let (&tag, name) = bytes.split_first()?;
                let projection = match tag {
                    1 => ReferenceKind::Signature,
                    2 => ReferenceKind::Evaluation,
                    _ => return None,
                };
                Some((std::str::from_utf8(name).ok()?, projection))
            })
    }
    /// Selection and source path.
    pub fn import(&self, id: ItemId) -> Option<&ImportSpec> {
        self.imports.get(self.items.get(id)?.import?)
    }
    /// All imports, including reexports.
    pub fn imports(&self) -> impl Iterator<Item = (ItemId, &str)> {
        self.items
            .iter()
            .filter_map(|(id, _)| Some((id, self.text(self.import(id)?.path)?)))
    }
    /// Declarations visible to dependents.
    pub fn external_surface(&self) -> impl Iterator<Item = (ItemId, &ItemHeader)> {
        self.items
            .iter()
            .filter(|(_, h)| h.visibility == Visibility::Public)
    }
    /// All declarations visible within the package.
    pub fn package_surface(&self) -> impl Iterator<Item = (ItemId, &ItemHeader)> {
        self.items
            .iter()
            .filter(|(_, h)| h.visibility != Visibility::Private)
    }
    /// Compute the local declaration projection without claiming semantic equivalence.
    pub fn local_decl_fingerprint(&self) -> LocalDeclFingerprint {
        use std::hash::{Hash, Hasher};
        let mut hasher = rustc_hash::FxHasher::default();
        for (_, item) in self.external_surface() {
            item.local_decl_fingerprint.hash(&mut hasher)
        }
        LocalDeclFingerprint(hasher.finish())
    }
}

impl ItemTree {
    // Private function bodies enter the interface projection only when a contract
    // depends on them. This walk also handles mutually recursive helper functions.
    pub(super) fn retain_reachable_values(&mut self) -> Result<(), super::ArenaError> {
        if !self.items.values().iter().any(|h| h.key.kind.evaluates()) {
            return Ok(());
        }
        let mut names = rustc_hash::FxHashMap::default();
        names.reserve(self.binders.len());
        for (id, _) in self.items.iter() {
            for b in self.binders(id).into_iter().flatten() {
                if let Some(n) = self.text(b.name) {
                    names.insert(n, id);
                }
            }
        }
        let mut seen = vec![false; self.items.len()];
        let mut work: Vec<_> = self
            .package_surface()
            .map(|(_, h)| h.inputs.value_references)
            .collect();
        while let Some(refs) = work.pop() {
            for (name, _) in self.references(refs) {
                let head = name.split("::").next().unwrap_or(name);
                if let Some(&id) = names.get(head)
                    && !seen[id.index()]
                    && let Some(h) = self.items.get(id)
                {
                    seen[id.index()] = true;
                    work.push(h.inputs.value_references);
                }
            }
        }
        drop(names);
        let mut start = 0;
        for (h, used) in self.items.values_mut().iter_mut().zip(seen) {
            let inputs = &mut h.inputs;
            let mut len = inputs.value_references.len();
            if !used && h.visibility == Visibility::Private {
                inputs.implementation = inputs.contract;
                len = inputs.references.len();
            }
            let old = inputs.value_references.start();
            self.refs.values_mut().copy_within(old..old + len, start);
            inputs.references = Slice::new(start, inputs.references.len())?;
            inputs.value_references = Slice::new(start, len)?;
            start += len;
        }
        self.refs.truncate(start);
        Ok(())
    }
}

impl ItemTree {
    pub(super) fn add_read(&mut self, name: &str, value: bool) -> Result<(), super::ArenaError> {
        self.refs.alloc(if value { 2 } else { 1 })?;
        self.refs.extend(name.as_bytes())?;
        self.refs.alloc(0)?;
        Ok(())
    }
    // Rebase tree-local name ranges without copying or hashing the implementation.
    pub(super) fn copy_header(
        &mut self,
        old: &Self,
        id: ItemId,
        body: &super::BodyHir,
    ) -> Result<(), super::ArenaError> {
        use super::ArenaError;
        let mut header = *old.items.get(id).ok_or(ArenaError)?;
        let first = self.binders.len();
        for binder in old.binders(id).ok_or(ArenaError)? {
            let name = self
                .names
                .extend(old.names.slice(binder.name).ok_or(ArenaError)?)?;
            self.binders.alloc(DeclBinder {
                name,
                imported: None,
            })?;
        }
        header.binders = Slice::new(first, self.binders.len() - first)?;
        let start = self.refs.len();
        let inputs = &mut header.inputs;
        if header.key.kind == ItemKind::Fn && header.visibility == Visibility::Private {
            self.refs
                .extend(old.refs.slice(inputs.references).ok_or(ArenaError)?)?;
            for dep in body.dependencies() {
                let (symbol, value) = match *dep {
                    super::BodyDependency::Signature(s) => (s, false),
                    super::BodyDependency::Value(s) => (s, true),
                };
                self.add_read(body.text(symbol).ok_or(ArenaError)?, value)?;
            }
        } else {
            self.refs
                .extend(old.refs.slice(inputs.value_references).ok_or(ArenaError)?)?;
        }
        inputs.references = Slice::new(start, inputs.references.len())?;
        inputs.value_references = Slice::new(start, self.refs.len() - start)?;
        if header.key.kind == ItemKind::Fn {
            inputs.implementation = body.eval_fingerprint();
        }
        self.items.alloc(header)?;
        Ok(())
    }
}
