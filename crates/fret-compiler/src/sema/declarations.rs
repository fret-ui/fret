use super::{HirResolver, checked_span, resolve::extract_param_handles, token_key};
use crate::{
    CompilerDiagnostic, RelatedSpan,
    hir::{BodyHir, Control, Declaration, HirStmt, ItemKind, OwnerId},
};
use std::collections::{BTreeMap, btree_map::Entry};

type Span = (u32, u32);

pub(super) struct UniqueDeclTable<K>(BTreeMap<K, Span>);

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
        if !matches!(
            body.root().kind,
            ItemKind::Tokens
                | ItemKind::Theme
                | ItemKind::Struct
                | ItemKind::Enum
                | ItemKind::TypeAlias
                | ItemKind::Fn
                | ItemKind::Component
                | ItemKind::Skin
                | ItemKind::Bus
                | ItemKind::Action
        ) {
            return;
        }
        let Some((snapshot, item, _)) = self.universe.body(owner) else {
            return;
        };
        let mut params = UniqueDeclTable::default();
        for (handle, param) in extract_param_handles(body) {
            if body.text(param.name) != Some("_")
                && let Some(site) = checked_span(snapshot, owner, handle)
                && let Some(first) = params.record(body.text(param.name), site)
            {
                self.duplicate(owner, "E207", "parameter", site, first);
            }
        }
        let mut generic = UniqueDeclTable::default();
        let mut blocks = Vec::new();
        if matches!(
            body.root().kind,
            ItemKind::Tokens | ItemKind::Theme | ItemKind::Struct | ItemKind::Enum
        ) {
            blocks.push(body.root().fields);
        }
        let mut sites = BTreeMap::new();
        for (i, range) in snapshot.source_map().statements(item, body) {
            let site = (range.start, range.end);
            match body.stmts()[i] {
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
