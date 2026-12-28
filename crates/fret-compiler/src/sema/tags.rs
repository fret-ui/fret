//! Resolve authored node tags, including roots delegated by explicit wrappers.
use super::{
    component::{component_body_block, is_flow_stmt},
    *,
};
use crate::{
    hir::{HirStmt, ItemKind, NodeId, OwnerId},
    model::nodes,
    query::Inputs,
};
use std::collections::BTreeSet;

fn root_node(u: &SemaUniverse<'_>, owner: OwnerId) -> Option<NodeId> {
    let (_, _, b) = u.body(owner)?;
    let mut flow = b
        .block(component_body_block(b)?)?
        .iter()
        .copied()
        .filter(|s| is_flow_stmt(*s));
    match (flow.next(), flow.next()) {
        (Some(HirStmt::Node(node)), None) => Some(node),
        _ => None,
    }
}

pub(crate) fn unresolved(
    i: &Inputs,
) -> Vec<(crate::query::FileId, String, crate::CompilerDiagnostic)> {
    let u = i.universe();
    let mut delegated = BTreeSet::new();
    let wrappers = i.snapshots.iter().flat_map(|(&file, snap)| {
        snap.items().items().iter().filter_map(move |(id, h)| {
            let wrapper = component::extract_wraps(snap.hir().body(id)?)?;
            Some((OwnerId::new(file, h.key), wrapper))
        })
    });
    for (mut owner, wrapper) in wrappers {
        let mut visited = BTreeSet::new();
        while visited.insert(owner) {
            let Some(id) = root_node(&u, owner) else {
                break;
            };
            let Some((_, _, b)) = u.body(owner) else {
                break;
            };
            let Some(tag) = b.nodes().get(id).and_then(|n| nominal_name(b, n.tag)) else {
                break;
            };
            if let Some(symbol) = u
                .resolve(owner.file, &tag)
                .filter(|s| s.kind == ItemKind::Component)
            {
                owner = symbol.owner;
                continue;
            }
            if crate::catalog::wrapper_declares_tag(&wrapper.path, &tag) {
                delegated.insert((owner, id));
            }
            break;
        }
    }
    let mut errors = Vec::new();
    for &file in &i.module_order {
        let snap = &i.snapshots[&file];
        for (item, h) in snap.items().items().iter() {
            let Some(b) = snap.hir().body(item) else {
                continue;
            };
            let owner = OwnerId::new(file, h.key);
            for (id, node) in b.nodes().iter() {
                let Some(tag) = nominal_name(b, node.tag) else {
                    continue;
                };
                if tag == "custom"
                    || nodes::element_properties(&tag).is_some()
                    || nodes::Controller::for_node_tag(&tag).is_some()
                    || u.resolve(file, &tag)
                        .is_some_and(|s| s.kind == ItemKind::Component)
                    || u.control(file, &tag).is_some()
                    || i.host_tags.binary_search(&tag).is_ok()
                    || delegated.contains(&(owner, id))
                {
                    continue;
                }
                let span = checked_span(snap, owner, id)
                    .map(|(start, end)| (start, end.min(start.saturating_add(tag.len() as u32))));
                let error = crate::CompilerDiagnostic::error(
                    "E202",
                    u.path(file),
                    span,
                    format!("unknown node tag `{tag}`"),
                );
                errors.push((file, tag, error));
            }
        }
    }
    errors
}
