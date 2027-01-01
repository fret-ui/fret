use std::collections::BTreeSet;

use fret_syntax::{
    SyntaxKind as K, SyntaxNode, SyntaxToken,
    ast::{self, AstNode},
};

use super::{DocumentIndex, ReferenceKind, SymbolKind, SymbolSite, bytes};

/// Return the callee and member kind when the cursor can name an inner export.
pub fn grouped_forwarding_at(node: &SyntaxNode, offset: usize) -> Option<(SymbolKind, String)> {
    let parents = || std::iter::successors(Some(node), |node| node.parent());
    let group = parents().find(|node| {
        matches!(
            node.kind(),
            K::ExportPartGroup | K::ExportOnGroup | K::ExportSlotGroup
        )
    })?;
    let (entry, kind) = match group.kind() {
        K::ExportPartGroup => (K::ExportPart, SymbolKind::PublicPart),
        K::ExportSlotGroup => (K::ExportSlot, SymbolKind::Slot),
        _ => (K::ExportOn, SymbolKind::Event),
    };
    let open = ast::token(group, K::LBrace)?;
    if offset < open.range().end as usize
        || ast::token(group, K::RBrace).is_some_and(|close| offset > close.range().start as usize)
    {
        return None;
    }
    if let Some(entry) = parents()
        .take_while(|node| node.range() != group.range())
        .find(|node| node.kind() == entry)
        && (ast::token(entry, K::Colon).is_some_and(|colon| offset >= colon.range().end as usize)
            || ast::token(entry, K::Eq).is_some_and(|equal| offset < equal.range().end as usize))
    {
        return None;
    }
    let owner = super::index::ancestor(group, K::Node).and_then(super::index::name)?;
    Some((kind, owner))
}

fn resolve_token<'a>(
    index: &'a DocumentIndex,
    kind: ReferenceKind,
    token: SyntaxToken,
    resolve: &dyn Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
) -> Option<SymbolSite<'a>> {
    let span = bytes(token.range());
    let reference = index
        .references()
        .iter()
        .find(|reference| reference.kind == kind && reference.span.bytes == span)?;
    index
        .resolve_reference(reference, resolve)
        .ok()?
        .map(|(site, _)| site)
}

impl<'a> SymbolSite<'a> {
    /// Resolve a forwarded event to the underlying payload declaration.
    pub fn event_source(
        mut self,
        resolve: &dyn Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
    ) -> Option<(Self, ast::Event)> {
        let mut visited = BTreeSet::new();
        while visited.insert((self.index.uri(), self.id)) {
            let node = self.syntax()?;
            if let Some(event) = ast::Event::cast(node.clone()) {
                return Some((self, event));
            }
            let inner = ast::ExportOn::cast(node)?.inner_event()?.identifier()?;
            self = resolve_token(self.index, ReferenceKind::Event, inner, resolve)?;
        }
        None
    }
}

impl DocumentIndex {
    /// Find the authored slot outlets that supply a named or anonymous slot's
    /// payload, following delegations in their respective module scopes.
    pub fn slot_sources<'a>(
        &'a self,
        component: &SyntaxNode,
        name: Option<&str>,
        resolve: &dyn Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
    ) -> Vec<(&'a DocumentIndex, SyntaxNode)> {
        self.slot_outlets(component, name, resolve)
    }

    pub(super) fn slot_outlets<'a>(
        &'a self,
        component: &SyntaxNode,
        name: Option<&str>,
        resolve: &dyn Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
    ) -> Vec<(&'a DocumentIndex, SyntaxNode)> {
        let mut pending = vec![(self, component.clone(), name.map(str::to_owned))];
        let mut visited = BTreeSet::new();
        let mut sources = Vec::new();
        while let Some((index, component, name)) = pending.pop() {
            if !visited.insert((index.uri(), component.range().start, name.clone())) {
                continue;
            }
            for outlet in component.descendants() {
                let matches_name = |key: Option<ast::SurfaceKey>| {
                    key.and_then(|key| key.identifier())
                        .as_ref()
                        .map(SyntaxToken::text)
                        == name.as_deref()
                };
                if let Some(slot) = ast::Slot::cast(outlet.clone()) {
                    if matches_name(slot.key()) {
                        sources.push((index, outlet));
                    }
                } else if let Some(export_slot) = ast::ExportSlot::cast(outlet.clone())
                    && matches_name(export_slot.name())
                {
                    let Some(callee) = super::index::ancestor(export_slot.syntax(), K::Node)
                        .and_then(|node| ast::child::<ast::Name>(node)?.segments().last())
                    else {
                        continue;
                    };
                    let Some(site) = resolve_token(index, ReferenceKind::Node, callee, resolve)
                    else {
                        continue;
                    };
                    let Some(component) = site.syntax() else {
                        continue;
                    };
                    let inner = export_slot
                        .inner_slot()
                        .and_then(|key| key.identifier())
                        .map(|token| token.text().to_owned());
                    pending.push((site.index, component, inner));
                } else if let Some(delegation) = ast::SlotDelegation::cast(outlet)
                    && matches_name(delegation.outer_name())
                {
                    // An explicit target declares its own fields, even when names coincide.
                    if delegation
                        .arguments()
                        .is_some_and(|args| args.arguments().any(|arg| arg.parameter().is_some()))
                    {
                        sources.push((index, delegation.syntax().clone()));
                        continue;
                    }
                    let Some(fill) = delegation
                        .syntax()
                        .parent()
                        .cloned()
                        .and_then(ast::FillSlot::cast)
                    else {
                        continue;
                    };
                    let Some(callee) = super::index::ancestor(fill.syntax(), K::Node)
                        .and_then(|node| ast::child::<ast::Name>(node)?.segments().last())
                    else {
                        continue;
                    };
                    let Some(site) = resolve_token(index, ReferenceKind::Node, callee, resolve)
                    else {
                        continue;
                    };
                    let Some(component) = site.syntax() else {
                        continue;
                    };
                    let inner = fill
                        .name()
                        .and_then(|key| key.identifier())
                        .map(|token| token.text().to_owned());
                    pending.push((site.index, component, inner));
                }
            }
        }
        sources
    }
}
