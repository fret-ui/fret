use super::{HirResolver, checked_span, resolve::extract_param_handles, token_key};
use crate::{
    CompilerDiagnostic, RelatedSpan,
    hir::{Anchor, BodyHir, Control, Declaration, HirPattern, HirStmt, ItemKind, OwnerId},
};
use std::collections::{BTreeMap, btree_map::Entry};

type Span = (u32, u32);

pub(crate) struct UniqueDeclTable<K>(BTreeMap<K, Span>);

impl<K> Default for UniqueDeclTable<K> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<K: Ord> UniqueDeclTable<K> {
    pub(super) fn record(&mut self, key: K, site: Span) -> Option<Span> {
        match self.0.entry(key) {
            Entry::Occupied(entry) => Some(*entry.get()),
            Entry::Vacant(entry) => {
                entry.insert(site);
                None
            }
        }
    }
}

impl<K: Ord + AsRef<str>> UniqueDeclTable<K> {
    pub(crate) fn bind(&mut self, name: K, site: Span) -> Option<Span> {
        if name.as_ref() == "_" {
            return None;
        }
        self.record(name, site)
    }
}

impl HirResolver<'_> {
    pub(super) fn duplicate(
        &mut self,
        owner: OwnerId,
        code: &str,
        what: &str,
        site: Span,
        first: Span,
    ) {
        let path = self.universe.path(owner.file);
        let mut d = CompilerDiagnostic::error(code, path, Some(site), format!("duplicate {what}"));
        d.related_spans = RelatedSpan {
            path: path.to_owned(),
            span: first,
            message: "first declaration here".into(),
        }
        .into();
        self.diagnostics.push(d);
    }

    // Check each sibling namespace before constructing lookup tables, even for unused items.
    pub(super) fn check_declarations(&mut self, owner: OwnerId, body: &BodyHir) {
        let Some((snapshot, item, _)) = self.universe.body(owner) else {
            return;
        };
        // Parameter handles span defaults and annotations. Anchor diagnostics to the name.
        let mut anchors = snapshot
            .source_map()
            .anchors(item, Anchor::Binder)
            .peekable();
        let mut params = UniqueDeclTable::default();
        for (handle, param) in extract_param_handles(body) {
            let Some(name) = body.text(param.name) else {
                continue;
            };
            let Some(span) = checked_span(snapshot, owner, handle) else {
                continue;
            };
            while anchors.peek().is_some_and(|a| a.start < span.0) {
                anchors.next();
            }
            let site = anchors
                .peek()
                .filter(|a| a.end <= span.1)
                .map_or(span, |a| (a.start, a.end));
            if let Some(first) = params.bind(name, site) {
                self.duplicate(owner, "E207", "parameter", site, first);
            }
        }
        let mut scopes: Vec<_> = (0..body.patterns().len()).collect();
        let mut generic = UniqueDeclTable::default();
        let mut blocks = Vec::new();
        if matches!(
            body.root().kind,
            ItemKind::Tokens | ItemKind::Theme | ItemKind::Struct | ItemKind::Enum
        ) {
            blocks.push(body.root().fields);
        }
        let mut sites = BTreeMap::new();
        let mut handlers = Vec::new();
        for (i, range) in snapshot.source_map().statements(item, body) {
            let site = (range.start, range.end);
            match body.stmts()[i] {
                HirStmt::Control(Control::For, block) => {
                    let mut first = None;
                    for stmt in body.block(block).unwrap_or_default() {
                        if let HirStmt::Pattern(p) = stmt {
                            scopes[p.index()] = *first.get_or_insert(p.index());
                        }
                    }
                }
                HirStmt::Control(c @ (Control::On(_) | Control::Fill(_)), block) => {
                    handlers.push((c, block))
                }
                HirStmt::Binder(_) => {
                    sites.insert(i, site);
                }
                HirStmt::Generic(name) => {
                    if let Some(first) = generic.record(body.text(name), site) {
                        self.duplicate(owner, "E207", "type parameter", site, first);
                    }
                }
                HirStmt::Declare(Declaration::Payload | Declaration::Group, b)
                | HirStmt::Control(Control::Payload(true), b) => {
                    blocks.push(b);
                    sites.insert(i, site);
                }
                HirStmt::Declare(
                    Declaration::Field
                    | Declaration::EnumCase
                    | Declaration::Theme
                    | Declaration::Token,
                    _,
                )
                | HirStmt::Control(Control::Payload(false), _) => {
                    sites.insert(i, site);
                }
                _ => {}
            }
        }
        // Parents follow their children in the arena. Propagate the binding scope
        // down first, then visit leaves in source order so duplicates always point
        // to the earliest binding, even across nested tuples and loop indices.
        for (i, pat) in body.patterns().values().iter().enumerate().rev() {
            let scope = scopes[i];
            match *pat {
                HirPattern::Named(_, p) => scopes[p.index()] = scope,
                HirPattern::Alternative(block)
                | HirPattern::Tuple(block)
                | HirPattern::Variant(_, block, _) => {
                    for stmt in body.block(block).unwrap_or_default() {
                        if let HirStmt::Pattern(p) = stmt {
                            scopes[p.index()] = scope;
                            // Other alternatives bind independently. Sema checks
                            // that they introduce the same names and types.
                            if matches!(pat, HirPattern::Alternative(_)) {
                                break;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let mut bindings = UniqueDeclTable::default();
        for (id, pat) in body.patterns().iter() {
            if let HirPattern::Bind(sym) = *pat
                && let Some(name) = body.text(sym).filter(|&name| name != "_")
                && let Some(site) = checked_span(snapshot, owner, id)
                && let Some(first) = bindings.record((scopes[id.index()], name), site)
            {
                self.duplicate(owner, "E207", "local binder", site, first);
            }
        }
        for forward in body.forwards().values() {
            if forward.kind == crate::hir::ForwardKind::Slot && forward.has_binder_list {
                handlers.push((Control::Fill(true), forward.payload));
            }
        }
        for (kind, block) in handlers {
            let mut names = UniqueDeclTable::default();
            let mut fields = std::collections::BTreeSet::new();
            let fill = matches!(kind, Control::Fill(_));
            for stmt in body.block(block).unwrap_or_default() {
                let HirStmt::Control(Control::Bind(false), arg) = *stmt else {
                    continue;
                };
                let Some(range) = body.block_range(arg) else {
                    continue;
                };
                for (offset, s) in body.block(arg).unwrap_or_default().iter().enumerate() {
                    match *s {
                        // Duplicate field names are reported by the slot contract.
                        HirStmt::Label(k) if fill && !fields.insert(body.text(k)) => break,
                        HirStmt::Binder(k) => {
                            if let Some(name) = body.text(k)
                                && let Some(&site) = sites.get(&(range.start() + offset))
                                && let Some(first) = names.bind(name, site)
                            {
                                self.duplicate(
                                    owner,
                                    "E207",
                                    if fill {
                                        "local binder in fill"
                                    } else {
                                        "local binder"
                                    },
                                    site,
                                    first,
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        for block in blocks {
            let Some(range) = body.block_range(block) else {
                continue;
            };
            let mut names = UniqueDeclTable::default();
            for (offset, stmt) in body.block(block).unwrap_or_default().iter().enumerate() {
                let (b, code, what) = match *stmt {
                    HirStmt::Declare(
                        Declaration::Group | Declaration::Theme | Declaration::Token,
                        b,
                    ) => (b, "E413", "token key"),
                    HirStmt::Declare(Declaration::Field, b) => (b, "E207", "field"),
                    HirStmt::Declare(Declaration::EnumCase, b) => (b, "E207", "enum variant"),
                    HirStmt::Control(Control::Payload(false), b) => (b, "E410", "slot argument"),
                    _ => continue,
                };
                let Some(&site) = sites.get(&(range.start() + offset)) else {
                    continue;
                };
                let Some(name) = body
                    .block(b)
                    .unwrap_or_default()
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Label(k) | HirStmt::Binder(k) => body.text(k),
                        _ => None,
                    })
                else {
                    continue;
                };
                let key = if matches!(body.root().kind, ItemKind::Tokens | ItemKind::Theme) {
                    token_key(name)
                } else {
                    name.to_owned()
                };
                if key.is_empty() {
                    self.diagnostics.push(CompilerDiagnostic::error(
                        "E413",
                        self.universe.path(owner.file),
                        Some(site),
                        "empty token key",
                    ));
                }
                if let Some(first) = names.record(key, site) {
                    self.duplicate(owner, code, what, site, first);
                }
            }
        }
    }
}
