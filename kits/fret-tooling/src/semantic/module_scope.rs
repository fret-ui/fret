use std::collections::BTreeMap;

use fret_data::asset::AssetUri;

use super::*;

const MAX_IMPORT_DEPTH: usize = 32;
const MAX_IMPORT_PROJECTIONS: usize = 512;

/// Declaration identified by its index and document-local position.
#[derive(Clone, Copy, Debug)]
pub struct SymbolSite<'a> {
    pub(crate) index: &'a DocumentIndex,
    pub(crate) id: usize,
}

impl<'a> SymbolSite<'a> {
    /// Selects a declaration by position, returning `None` outside `index.symbols()`.
    pub fn new(index: &'a DocumentIndex, id: usize) -> Option<Self> {
        (id < index.symbols().len()).then_some(Self { index, id })
    }

    /// Document owning the declaration.
    pub fn index(&self) -> &'a DocumentIndex {
        self.index
    }

    /// Zero-based index into the document’s symbol slice.
    pub fn id(&self) -> usize {
        self.id
    }

    /// Borrows the declaration at this site’s symbol index.
    pub fn symbol(&self) -> &'a Symbol {
        &self.index.symbols()[self.id]
    }

    /// Finds the syntax node exactly covering the declaration span.
    pub fn syntax(&self) -> Option<fret_syntax::SyntaxNode> {
        let span = self.symbol().declaration.bytes;
        let mut node = self.index.parse().root();
        loop {
            if bytes(node.range()) == span {
                return Some(node);
            }
            let child = node.children().find(|child| {
                let range = bytes(child.range());
                range.start <= span.start && span.end <= range.end
            })?;
            node = child;
        }
    }

    /// Return the representative shared by declarations of the same contract member.
    pub fn contract_representative(self) -> Result<Self, RenameError> {
        let members = self.index.contract_members(self.id)?;
        let id = self.index.primary_member(self.id, &members);
        Ok(Self { id, ..self })
    }

    fn key(&self) -> (&'a str, usize) {
        (self.index.uri(), self.id)
    }
}

/// A visible spelling with both declaration and rename provenance.
#[derive(Clone, Debug)]
pub struct ImportedSymbol<'a> {
    /// Name visible in the importing scope.
    pub spelling: String,
    /// Site of the original declaration.
    pub declaration: SymbolSite<'a>,
    /// Site whose binding controls renames of this spelling.
    pub binding: SymbolSite<'a>,
    /// Import location introducing the name.
    pub import_span: Span,
    visibility: Visibility,
}

impl ImportedSymbol<'_> {
    fn can_reexport(&self, visibility: Visibility) -> bool {
        self.visibility != Visibility::Package || visibility != Visibility::Public
    }
}

impl SymbolKind {
    /// Whether the symbol participates in type lookup.
    pub fn is_type(self) -> bool {
        matches!(
            self,
            Self::Enum | Self::Record | Self::TypeAlias | Self::TypeParameter
        )
    }

    /// Whether the symbol can resolve as a value binding.
    pub fn is_value(self) -> bool {
        matches!(
            self,
            Self::Param
                | Self::State
                | Self::Computed
                | Self::Extern
                | Self::Local
                | Self::SlotBinding
                | Self::Constant
        )
    }

    pub(super) fn module_symbol(self) -> bool {
        matches!(
            self,
            Self::Template
                | Self::Bus
                | Self::Enum
                | Self::Record
                | Self::TypeAlias
                | Self::Context
                | Self::Constant
                | Self::Function
                | Self::Action
                | Self::Extern
                | Self::Skin
                | Self::Theme
                | Self::TokenSchema
                | Self::TokenAlias
                | Self::Keyframes
        )
    }
}

impl ReferenceKind {
    pub(super) fn accepts(self, symbol: SymbolKind) -> bool {
        use SymbolKind as S;
        match self {
            Self::ImportAlias => symbol == S::ImportAlias,
            Self::ImportItem => symbol.module_symbol(),
            Self::Node => symbol == S::Template,
            Self::Value => symbol.is_value() || symbol == S::Action,
            Self::Constant => symbol == S::Constant,
            Self::Write => symbol.is_value() && symbol != S::Constant,
            Self::Call => matches!(symbol, S::Function | S::Action),
            Self::Action => symbol == S::Action,
            Self::Handle => symbol == S::Handle,
            Self::TokenRoot => matches!(symbol, S::TokenSchema | S::TokenAlias),
            Self::Token => symbol == S::Token,
            Self::Type => symbol.is_type(),
            Self::TypeQualifier => symbol.is_type() || symbol == S::Bus,
            Self::EnumCase => symbol == S::EnumCase,
            Self::Context => symbol == S::Context,
            Self::Skin => symbol == S::Skin,
            Self::Theme => symbol == S::Theme,
            Self::Keyframes => symbol == S::Keyframes,
            Self::Param => symbol == S::Param,
            Self::Event => symbol == S::Event,
            Self::Output => symbol == S::Output,
            Self::Slot => symbol == S::Slot,
            Self::PublicPart | Self::PartExport => symbol == S::PublicPart,
        }
    }
}

impl DocumentIndex {
    /// Resolves only the bindings actually exposed by imports at this source site.
    pub fn imported_symbols<'a>(
        &'a self,
        offset: usize,
        resolve: impl Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
    ) -> Vec<ImportedSymbol<'a>> {
        let mut graph = Imports::new(self, &resolve);
        dedup_exports(
            self.imports()
                .iter()
                .filter(|import| covers(import.scope, offset))
                .flat_map(|import| graph.through(self, import)),
        )
    }

    /// Lists the names that can be selected on the import edge with this path span.
    pub fn import_candidates<'a>(
        &'a self,
        path: ByteSpan,
        resolve: impl Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
    ) -> Vec<ImportedSymbol<'a>> {
        let Some(import) = self
            .imports()
            .iter()
            .find(|import| import.span.bytes == path && import.selection.is_some())
        else {
            return Vec::new();
        };
        let exports = Imports::new(self, &resolve).accessible(self, import);
        selectable_exports(&exports, import.visibility)
            .into_values()
            .flatten()
            .cloned()
            .collect()
    }

    /// Resolves the source spelling of a selective import, including when the
    /// cursor is on its explicit alias. The binding is from the imported module.
    pub fn imported_item<'a>(
        &'a self,
        span: ByteSpan,
        resolve: impl Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
    ) -> Option<ImportedSymbol<'a>> {
        let (import, item) = self.imports().iter().find_map(|import| {
            let item = import.selection.as_ref()?.iter().find(|item| {
                item.span.bytes == span || item.alias.is_some_and(|alias| alias.bytes == span)
            })?;
            Some((import, item))
        })?;
        let mut graph = Imports::new(self, &resolve);
        let exports = graph.accessible(self, import);
        selectable_exports(&exports, import.visibility)
            .get(item.name.as_str())
            .and_then(|item| item.cloned())
    }

    /// Resolves lexical uses and module references using authored import edges.
    /// The first site is the declaration and the second is the binding to rename.
    pub fn resolve_reference<'a>(
        &'a self,
        reference: &Reference,
        resolve: impl Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
    ) -> Result<Option<(SymbolSite<'a>, SymbolSite<'a>)>, RenameError> {
        self.resolve_reference_with(reference, &resolve, |_| true)
    }

    pub(super) fn resolve_reference_with<'a>(
        &'a self,
        reference: &Reference,
        resolve: &dyn Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
        use_local: impl Fn(&Symbol) -> bool,
    ) -> Result<Option<(SymbolSite<'a>, SymbolSite<'a>)>, RenameError> {
        use ReferenceKind as R;
        let span = reference.span.bytes;
        if reference.kind == R::ImportItem {
            return Ok(self
                .imported_item(span, resolve)
                .map(|item| (item.declaration, item.binding)));
        }
        let qualifier = reference.qualifier.as_deref();
        let offset = span.start;
        let mut imports = None;
        let mut lookup = |kind: ReferenceKind, qualifier: Option<&str>, name: &str| {
            if qualifier.is_none() {
                let mut locals = self
                    .symbols()
                    .iter()
                    .enumerate()
                    .filter(|(_, symbol)| {
                        symbol.name == name
                            && kind.accepts(symbol.kind)
                            && covers(symbol.scope, offset)
                            && use_local(symbol)
                    })
                    .collect::<Vec<_>>();
                let width = |symbol: &Symbol| symbol.scope.end - symbol.scope.start;
                locals.sort_by_key(|(_, symbol)| width(symbol));
                if let Some(&(id, symbol)) = locals.first() {
                    let mut site = SymbolSite { index: self, id };
                    if locals
                        .get(1)
                        .is_some_and(|(_, other)| width(other) == width(symbol))
                    {
                        let members = self.contract_members(id)?;
                        if members.len() == 1 {
                            return Err(RenameError::Ambiguous);
                        }
                        site.id = self.primary_member(id, &members);
                    }
                    return Ok(Some((site, site)));
                }
            }
            let spelling = qualified(qualifier, name);
            let mut candidates = imports
                .get_or_insert_with(|| self.imported_symbols(offset, resolve))
                .iter()
                .filter(|item| {
                    item.spelling == spelling && kind.accepts(item.declaration.symbol().kind)
                });
            let Some(first) = candidates.next() else {
                return Ok(None);
            };
            if candidates.next().is_some() {
                return Err(RenameError::Ambiguous);
            }
            Ok(Some((first.declaration, first.binding)))
        };
        if reference.kind == R::Token
            || reference.kind == R::TokenRoot
                && lookup(R::TokenRoot, qualifier, &reference.name)?.is_none()
        {
            let owner = reference
                .owner
                .as_deref()
                .map_or_else(|| qualified(qualifier, &reference.name), str::to_owned);
            if matches!(owner.as_str(), "view" | "env") {
                return Ok(None);
            }
            let (prefix, name) = split_owner(&owner);
            let schema = lookup(R::TokenRoot, prefix, name)?.map(|(site, _)| site);
            let (schema, alias) = if schema.is_some() {
                (schema, None)
            } else {
                let alias = lookup(R::ImportAlias, prefix, name)?;
                let prefix = format!("{owner}::");
                let mut visible =
                    self.imported_symbols(offset, resolve)
                        .into_iter()
                        .filter(|item| {
                            item.declaration.symbol().kind == SymbolKind::TokenSchema
                                && item
                                    .spelling
                                    .strip_prefix(&prefix)
                                    .is_some_and(|suffix| !suffix.contains("::"))
                        });
                let schema = visible.next().map(|item| item.declaration);
                if visible.next().is_some() {
                    return Ok(None);
                }
                (schema, alias)
            };
            let Some(schema) = schema else {
                return Ok(None);
            };
            return if reference.kind == R::TokenRoot {
                Ok(alias)
            } else {
                member_of(schema, R::Token, &reference.name)
            };
        }
        if let Some(owner) = reference.owner.as_deref()
            && matches!(
                reference.kind,
                R::Param | R::Event | R::Output | R::Slot | R::PublicPart | R::PartExport
            )
        {
            let handle_owner;
            let owner = if let Some(handle) = owner.strip_prefix('&') {
                let Some((site, _)) = lookup(R::Handle, None, handle)? else {
                    return Ok(None);
                };
                let Some(name) = site
                    .syntax()
                    .as_ref()
                    .and_then(|node| node.parent())
                    .and_then(super::index::name)
                else {
                    return Ok(None);
                };
                handle_owner = name;
                handle_owner.as_str()
            } else {
                owner
            };
            let (prefix, name) = split_owner(owner);
            let mut target = lookup(R::Node, prefix, name)?;
            if target.is_none() && reference.kind == R::Param {
                target = lookup(R::Skin, prefix, name)?;
            }
            return target.map_or(Ok(None), |(site, _)| {
                if reference.slot_payload {
                    slot_field(site, qualifier, &reference.name, resolve)
                } else {
                    member_of(site, reference.kind, &reference.name)
                }
            });
        }
        if matches!(reference.kind, R::Value | R::Write | R::Call | R::Action)
            && let Some(owner) = qualifier
        {
            let (prefix, name) = split_owner(owner);
            if let Some((bus, _)) = lookup(R::TypeQualifier, prefix, name)?
                && bus.symbol().kind == SymbolKind::Bus
            {
                return member_of(bus, reference.kind, &reference.name);
            }
        }
        if reference.kind != R::EnumCase
            && let Some(found) = lookup(reference.kind, qualifier, &reference.name)?
        {
            return Ok(Some(found));
        }
        if matches!(
            reference.kind,
            ReferenceKind::EnumCase | ReferenceKind::Value | ReferenceKind::Call
        ) && let Some(owner) = qualifier
        {
            let (prefix, name) = owner
                .rsplit_once("::")
                .map_or((None, owner), |(prefix, name)| (Some(prefix), name));
            if let Some((owner, _)) = lookup(ReferenceKind::Type, prefix, name)?
                && owner.symbol().kind == SymbolKind::Enum
                && let Some(id) = owner.index.symbols().iter().position(|symbol| {
                    symbol.kind == SymbolKind::EnumCase
                        && symbol.name == reference.name
                        && symbol.scope == owner.symbol().declaration.bytes
                })
            {
                let member = SymbolSite {
                    index: owner.index,
                    id,
                };
                return Ok(Some((member, member)));
            }
        }
        Ok(None)
    }
}

struct Imports<'a, 'r, F> {
    resolve: &'r F,
    active: Vec<&'a str>,
    exports: BTreeMap<&'a str, Vec<ImportedSymbol<'a>>>,
}

impl<'a, 'r, F: Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>> Imports<'a, 'r, F> {
    fn new(index: &'a DocumentIndex, resolve: &'r F) -> Self {
        Self {
            resolve,
            active: vec![index.uri()],
            exports: BTreeMap::new(),
        }
    }

    fn through(&mut self, from: &'a DocumentIndex, import: &Import) -> Vec<ImportedSymbol<'a>> {
        let mut available = self.accessible(from, import);
        if let Some(items) = &import.selection {
            let selectable = selectable_exports(&available, import.visibility);
            return items
                .iter()
                .filter_map(|item| {
                    let mut found = selectable.get(item.name.as_str())?.cloned()?;
                    if let Some(span) = item.alias {
                        let id = from.symbols().iter().position(|symbol| {
                            symbol.kind == SymbolKind::SelectiveAlias && symbol.span == span
                        })?;
                        found.binding = SymbolSite { index: from, id };
                        found.spelling = found.binding.symbol().name.clone();
                    }
                    found.visibility = import.visibility;
                    Some(found)
                })
                .collect();
        }
        available.retain(|item| item.can_reexport(import.visibility));
        for item in &mut available {
            item.visibility = import.visibility;
            if let Some(alias) = &import.alias {
                item.spelling = qualified(Some(alias), &item.spelling);
            }
        }
        available
    }

    fn accessible(&mut self, from: &'a DocumentIndex, import: &Import) -> Vec<ImportedSymbol<'a>> {
        let Some(target) = (self.resolve)(from, &import.path) else {
            return Vec::new();
        };
        if self.active.contains(&target.uri()) || self.active.len() == MAX_IMPORT_DEPTH {
            return Vec::new();
        }
        self.collect_exports(target);
        // An export reached through a package dependency exposes its public surface.
        let same_package = crate::project::package_import(&import.path).is_none()
            && same_package(from.uri(), target.uri());
        self.exports
            .get(target.uri())
            .into_iter()
            .flatten()
            .filter(|item| item.visibility != Visibility::Package || same_package)
            .map(|item| ImportedSymbol {
                import_span: import.span,
                ..item.clone()
            })
            .collect()
    }

    fn collect_exports(&mut self, target: &'a DocumentIndex) {
        if self.exports.contains_key(target.uri()) || self.exports.len() >= MAX_IMPORT_PROJECTIONS {
            return;
        }
        self.active.push(target.uri());
        let module = bytes(target.parse().root().range());
        let mut exports = target
            .symbols()
            .iter()
            .enumerate()
            .filter_map(|(id, symbol)| {
                if symbol.visibility == Visibility::Private
                    || symbol.scope != module
                    || !(symbol.kind.module_symbol() || symbol.kind == SymbolKind::ImportAlias)
                {
                    return None;
                }
                let site = SymbolSite { index: target, id };
                Some(ImportedSymbol {
                    spelling: symbol.name.clone(),
                    declaration: site,
                    binding: site,
                    visibility: symbol.visibility,
                    import_span: symbol.span,
                })
            })
            .collect::<Vec<_>>();
        for import in target
            .imports()
            .iter()
            .filter(|import| import.scope == module && import.exported)
        {
            exports.extend(self.through(target, import));
        }
        self.active.pop();
        self.exports.insert(target.uri(), dedup_exports(exports));
    }
}

fn dedup_exports<'a>(
    exports: impl IntoIterator<Item = ImportedSymbol<'a>>,
) -> Vec<ImportedSymbol<'a>> {
    let mut positions = BTreeMap::new();
    let mut unique: Vec<ImportedSymbol<'_>> = Vec::new();
    for item in exports {
        let key = (item.spelling.clone(), item.declaration.key());
        let position = *positions.entry(key).or_insert(unique.len());
        if let Some(previous) = unique.get_mut(position) {
            if item.visibility > previous.visibility {
                *previous = item;
            }
        } else {
            unique.push(item);
        }
    }
    unique
}

fn selectable_exports<'a, 'items>(
    items: &'items [ImportedSymbol<'a>],
    visibility: Visibility,
) -> BTreeMap<&'items str, Option<&'items ImportedSymbol<'a>>> {
    let mut unique = BTreeMap::new();
    for item in items.iter().filter(|item| {
        item.declaration.symbol().kind.module_symbol() && !item.spelling.contains("::")
    }) {
        unique
            .entry(item.spelling.as_str())
            .and_modify(|candidate| *candidate = None)
            .or_insert(Some(item));
    }
    // Package admission happened on the edge. Check uniqueness before re-export visibility.
    unique.retain(|_, item| item.is_some_and(|item| item.can_reexport(visibility)));
    unique
}

fn qualified(prefix: Option<&str>, name: &str) -> String {
    prefix.map_or_else(|| name.to_owned(), |prefix| format!("{prefix}::{name}"))
}

fn split_owner(owner: &str) -> (Option<&str>, &str) {
    owner
        .rsplit_once("::")
        .map_or((None, owner), |(prefix, name)| (Some(prefix), name))
}

fn member_of<'a>(
    site: SymbolSite<'a>,
    kind: ReferenceKind,
    name: &str,
) -> Result<Option<(SymbolSite<'a>, SymbolSite<'a>)>, RenameError> {
    member_matching(site, name, |symbol| kind.accepts(symbol))
}

fn slot_field<'a>(
    site: SymbolSite<'a>,
    name: Option<&str>,
    field: &str,
    resolve: &dyn Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
) -> Result<Option<(SymbolSite<'a>, SymbolSite<'a>)>, RenameError> {
    let Some(component) = site.syntax() else {
        return Ok(None);
    };
    let mut origin: Option<SymbolSite<'a>> = None;
    for (index, outlet) in site.index.slot_outlets(&component, name, resolve) {
        let range = bytes(outlet.range());
        for (id, _) in index.symbols().iter().enumerate().filter(|(_, symbol)| {
            symbol.kind == SymbolKind::Field
                && symbol.name == field
                && covers(range, symbol.span.bytes.start)
        }) {
            let candidate = SymbolSite { index, id };
            if candidate.syntax().is_none_or(|node| {
                super::index::slot_owner(&node).is_none_or(|slot| bytes(slot.range()) != range)
            }) {
                continue;
            }
            let candidate = candidate.contract_representative()?;
            if origin.is_some_and(|earlier| earlier.key() != candidate.key()) {
                return Err(RenameError::Ambiguous);
            }
            origin = Some(candidate);
        }
    }
    Ok(origin.map(|field| (field, field)))
}

fn member_matching<'a>(
    site: SymbolSite<'a>,
    name: &str,
    accepts: impl Fn(SymbolKind) -> bool,
) -> Result<Option<(SymbolSite<'a>, SymbolSite<'a>)>, RenameError> {
    let scope = site.symbol().declaration.bytes;
    let mut candidates = site
        .index
        .symbols()
        .iter()
        .enumerate()
        .filter(|(_, symbol)| symbol.name == name && accepts(symbol.kind) && symbol.scope == scope);
    let Some((id, _)) = candidates.next() else {
        return Ok(None);
    };
    let mut member = SymbolSite {
        index: site.index,
        id,
    };
    if candidates.next().is_some() {
        let members = site.index.contract_members(id)?;
        if members.len() == 1 {
            return Err(RenameError::Ambiguous);
        }
        member.id = site.index.primary_member(id, &members);
    }
    Ok(Some((member, member)))
}

fn same_package(from: &str, target: &str) -> bool {
    fn scope(uri: &AssetUri) -> (&str, &str) {
        if let Some(package) = uri.package_id() {
            ("", package)
        } else if let Some(scheme) = uri.scheme() {
            (
                scheme,
                uri.scheme_path()
                    .unwrap_or_default()
                    .split('/')
                    .next()
                    .unwrap_or_default(),
            )
        } else {
            ("", "")
        }
    }
    AssetUri::new(from)
        .ok()
        .zip(AssetUri::new(target).ok())
        .is_some_and(|(from, target)| scope(&from) == scope(&target))
}

// Mutually exclusive outlets share a component API. Keep physical declarations
// for navigation and edits, with the first outlet as the lookup representative.
impl DocumentIndex {
    fn primary_member(&self, id: usize, members: &[usize]) -> usize {
        if self.symbols[id].kind == SymbolKind::Event {
            return members
                .iter()
                .copied()
                .find(|&id| {
                    (SymbolSite { index: self, id })
                        .syntax()
                        .is_some_and(|node| node.kind() == SyntaxKind::Event)
                })
                .or_else(|| members.first().copied())
                .unwrap_or(id);
        }
        members.first().copied().unwrap_or(id)
    }

    pub(super) fn contract_members(&self, id: usize) -> Result<Vec<usize>, RenameError> {
        use SymbolKind as S;
        use fret_syntax::SyntaxKind as K;
        let symbol = &self.symbols[id];
        if symbol.kind == S::Event {
            let members: Vec<_> = self
                .symbols
                .iter()
                .enumerate()
                .filter(|(_, other)| {
                    other.kind == symbol.kind
                        && other.name == symbol.name
                        && other.scope == symbol.scope
                })
                .map(|(id, _)| id)
                .collect();
            if members
                .iter()
                .filter(|&&id| {
                    (SymbolSite { index: self, id })
                        .syntax()
                        .is_some_and(|node| node.kind() == K::Event)
                })
                .count()
                > 1
            {
                return Err(RenameError::Ambiguous);
            }
            return Ok(members);
        }
        if !matches!(symbol.kind, S::Slot | S::Field) {
            return Ok(vec![id]);
        }
        let syntax = |id| {
            SymbolSite { index: self, id }
                .syntax()
                .ok_or(RenameError::Missing)
        };
        let node = syntax(id)?;
        if symbol.kind == S::Field && node.kind() != K::SlotHeadArg {
            return Ok(vec![id]);
        }
        let slot = if symbol.kind == S::Slot {
            &node
        } else {
            super::index::slot_owner(&node).ok_or(RenameError::Missing)?
        };
        let component = super::index::ancestor(slot, K::Component).ok_or(RenameError::Missing)?;
        let key = |slot: &fret_syntax::SyntaxNode| {
            use fret_syntax::ast::{self, AstNode};
            match slot.kind() {
                K::Slot => ast::Slot::cast(slot.clone())?.key(),
                K::SlotDelegation => ast::SlotDelegation::cast(slot.clone())?.outer_name(),
                K::ExportSlot => ast::ExportSlot::cast(slot.clone())?.name(),
                _ => None,
            }
            .and_then(|key| key.identifier().map(|token| token.text().to_owned()))
        };
        let name = key(slot);
        let mut outlets = Vec::new();
        let mut members = Vec::new();
        let mut contract = None;
        for outlet in component.descendants().filter(|n| {
            matches!(n.kind(), K::Slot | K::SlotDelegation | K::ExportSlot) && key(n) == name
        }) {
            let range = bytes(outlet.range());
            let branches = std::iter::successors(outlet.parent(), |p| p.parent())
                .filter(|p| matches!(p.kind(), K::IfNode | K::MatchNode))
                .filter_map(|p| {
                    let branch = p.children().find(|child| {
                        matches!(child.kind(), K::Body | K::ElseNode | K::NodeArm)
                            && covers(bytes(child.range()), range.start)
                    })?;
                    Some((p.range(), branch.range()))
                })
                .collect::<Vec<_>>();
            if outlets.iter().any(|previous: &Vec<_>| {
                !branches.iter().any(|(parent, side)| {
                    previous
                        .iter()
                        .any(|(other, branch)| parent == other && side != branch)
                })
            }) {
                return Err(RenameError::Ambiguous);
            }
            outlets.push(branches);
            let mut keys = std::collections::BTreeSet::new();
            for (i, member) in self
                .symbols
                .iter()
                .enumerate()
                .filter(|(_, s)| covers(range, s.declaration.bytes.start))
            {
                if member.kind == S::Field
                    && super::index::slot_owner(&syntax(i)?)
                        .is_some_and(|n| n.range() == outlet.range())
                {
                    if !keys.insert(&member.name) {
                        return Err(RenameError::Ambiguous);
                    }
                    if symbol.kind == S::Field && member.name == symbol.name {
                        members.push(i);
                    }
                } else if symbol.kind == S::Slot
                    && member.kind == S::Slot
                    && member.declaration.bytes == range
                {
                    members.push(i);
                }
            }
            if outlet.kind() == K::Slot
                && contract
                    .replace(keys.clone())
                    .is_some_and(|old| old != keys)
            {
                return Err(RenameError::Conflict);
            }
        }
        if !members.contains(&id) {
            return Err(RenameError::Missing);
        }
        Ok(members)
    }
}
