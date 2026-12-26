//! Project the checked image while preserving the App's host contract and entry tables.

use super::*;
use crate::linker::BindingValue;
use resources::{asset_expressions, asset_expressions_mut};
use tokens::IMPORTED_SCHEMA_ID;

#[cfg(test)]
mod tests;

pub(crate) type Origin = (usize, u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Reach {
    /// A declaration site independent of instantiation.
    Declaration(Origin),
    /// One checked component specialization or expression owner.
    Owner(u16),
}

pub(crate) fn project(
    program: &LinkedProgram,
    checked: &mut Checked,
    role: PackageRole,
    profile: &MountProfile,
) -> Vec<CompilerDiagnostic> {
    let (owners, declarations) = closure(program, checked, role);
    let mut diagnostics = if role == PackageRole::Mod {
        mod_diagnostics(program, checked, &declarations)
    } else {
        Vec::new()
    };
    if diagnostics
        .iter()
        .any(|item| item.severity == Severity::Error)
    {
        return diagnostics;
    }
    checked
        .tokens
        .themes
        .retain(|theme| declarations.contains(&theme.origin));
    checked
        .tokens
        .definitions
        .retain(|origin, _| declarations.contains(origin));
    checked
        .skin_ids
        .retain(|origin, _| declarations.contains(origin));
    compact_owners(checked, &owners);
    if role == PackageRole::Mod {
        for binding in &checked.bindings {
            let owner = &checked.owners[usize::from(binding.owner)];
            if !matches!(
                owner.kind,
                DagOwnerKind::ModSkin | DagOwnerKind::ModOverride
            ) {
                continue;
            }
            let value = &mut checked.dags[binding.dag as usize].root;
            let folded = tokens::fold(value.clone());
            let normalized =
                if binding.name == "box_shadow" && checked.types.list_elem(folded.ty).is_some() {
                    checked
                        .types
                        .mod_shadow_list(profile, folded)
                        .map(|(record, extra)| {
                            let reserved = &mut checked.admission.offscreen_layers;
                            *reserved = reserved.saturating_add(extra);
                            record
                        })
                } else {
                    resources::mod_property_cost(&checked.types, profile, &binding.name, &folded)
                        .map(|_| folded)
                };
            let Some(folded) = normalized else {
                diagnostics.push(CompilerDiagnostic::error(
                    "E613",
                    &program.modules[owner.module].path,
                    Some((binding.span, binding.end)),
                    format!("`{}` exceeds the Mod property bounds", binding.name),
                ));
                continue;
            };
            if resources::mod_composite_property(&binding.name) {
                *value = folded;
            }
        }
        project_imported_slots(checked);
    }
    checked
        .resources
        .project(program, &mut checked.dags, &mut checked.tokens);
    diagnostics
}

pub(crate) fn mod_type_roots(checked: &Checked) -> impl Iterator<Item = Ty> + '_ {
    asset_expressions(&checked.dags, &checked.tokens)
        .flat_map(Expr::preorder)
        .map(|expr| expr.ty)
        .chain(checked.tokens.imports.iter().map(|slot| slot.ty))
        .chain(
            checked
                .skin_luts
                .values()
                .flat_map(|lut| lut.parameters.iter().map(|parameter| parameter.ty)),
        )
        .chain(checked.state_types.values().copied())
}

fn project_imported_slots(checked: &mut Checked) {
    let mut old_slots: BTreeSet<_> = asset_expressions(&checked.dags, &checked.tokens)
        .flat_map(Expr::preorder)
        .filter_map(|expr| match expr.kind {
            ExprKind::Load {
                opcode: OP_LOAD_TOKEN,
                a: IMPORTED_SCHEMA_ID,
                b,
            } => Some(b),
            _ => None,
        })
        .collect();
    // A theme can write a host slot even when no live expression reads it.
    for theme in &checked.tokens.themes {
        old_slots.extend(
            theme
                .values
                .keys()
                .filter_map(|key| checked.tokens.import_id(theme.schema, key)),
        );
    }
    let relocated: BTreeMap<_, _> = old_slots.into_iter().zip(0u16..).collect();
    checked.tokens.relocate_imports(&relocated);
    for value in asset_expressions_mut(&mut checked.dags, &mut checked.tokens) {
        value.visit_mut(&mut |expr| {
            if let ExprKind::Load {
                opcode: OP_LOAD_TOKEN,
                a: IMPORTED_SCHEMA_ID,
                b,
            } = &mut expr.kind
                && let Some(&slot) = relocated.get(b)
            {
                *b = slot;
            }
        });
    }
}

fn closure(
    program: &LinkedProgram,
    checked: &Checked,
    role: PackageRole,
) -> (BTreeSet<u16>, BTreeSet<Origin>) {
    let mut pending = Vec::new();
    let mut by_origin = BTreeMap::<_, Vec<_>>::new();
    let bindings: BTreeSet<_> = checked
        .bindings
        .iter()
        .map(|binding| binding.owner)
        .collect();
    for (id, owner) in (0..).zip(&checked.owners) {
        by_origin.entry(owner.origin()).or_default().push(id);
        let root_owned = program.modules[owner.module].package == program.root;
        let seed = match (role, owner.node.kind()) {
            (PackageRole::App, K::Component) => {
                // Only the App's own templates are standalone by name. Dependency
                // templates enter through calls, re-exports, or lexical row entries.
                root_owned || !owner.entry_names.is_empty()
            }
            (PackageRole::App, K::Extern | K::State | K::Computed | K::ContextDecl | K::Keymap) => {
                bindings.contains(&id)
            }
            (PackageRole::Mod, K::ModOverride) => true,
            (_, K::Skin | K::Keyframes) => root_owned,
            _ => false,
        };
        if seed {
            pending.push(Reach::Owner(id));
        }
    }
    for (&origin, schema) in &checked.tokens.definitions {
        if program.modules[origin.0].package == program.root
            || role == PackageRole::App && schema.exported
        {
            pending.push(Reach::Declaration(origin));
        }
    }
    for theme in &checked.tokens.themes {
        if program.modules[theme.origin.0].package == program.root
            || role == PackageRole::App && theme.exported
        {
            pending.push(Reach::Declaration(theme.origin));
        }
    }

    let mut visited = BTreeSet::new();
    let mut owners = BTreeSet::new();
    let mut declarations = BTreeSet::new();
    let mut namespaces = BTreeSet::new();
    let mut exports: Vec<_> = program.facade_modules(program.root).collect();
    exports.extend(program.packages[program.root].entry);
    while let Some(module) = exports.pop() {
        if namespaces.insert(module) {
            for (_, binding) in program.public_bindings(module) {
                match binding {
                    BindingValue::Symbol(symbol) => pending.push(Reach::Declaration((
                        symbol.module,
                        symbol.node.range().start,
                    ))),
                    BindingValue::Namespace(module) => exports.push(*module),
                }
            }
        }
    }
    while let Some(reach) = pending.pop() {
        if !visited.insert(reach) {
            continue;
        }
        if let Some(references) = checked.references.get(&reach) {
            pending.extend(references.iter().copied().map(Reach::Declaration));
        }
        match reach {
            Reach::Owner(id) => {
                let Some(owner) = checked.owners.get(usize::from(id)) else {
                    continue;
                };
                owners.insert(id);
                declarations.insert(owner.origin());
                pending.extend(
                    checked
                        .component_calls
                        .range((id, 0)..=(id, u32::MAX))
                        .map(|(_, &callee)| Reach::Owner(callee)),
                );
            }
            Reach::Declaration(origin) => {
                declarations.insert(origin);
                pending.extend(
                    by_origin
                        .get(&origin)
                        .into_iter()
                        .flatten()
                        .copied()
                        .map(Reach::Owner),
                );
            }
        }
    }
    (owners, declarations)
}

fn mod_diagnostics(
    program: &LinkedProgram,
    checked: &Checked,
    declarations: &BTreeSet<Origin>,
) -> Vec<CompilerDiagnostic> {
    let mut diagnostics = Vec::new();
    for &module in program.emission_modules() {
        let source = &program.modules[module];
        if source.package == program.root {
            continue;
        }
        for item in source.ast.items() {
            let node = item.syntax();
            if declarations.contains(&(module, node.range().start)) {
                program.check_mod_declaration(module, node, &mut diagnostics);
            }
        }
    }
    structure::check_projected_mod_skins(program, declarations, &mut diagnostics);
    // A direct imported value that would carry an App-only type must be rejected before encoding.
    for dag in &checked.dags {
        if checked
            .owners
            .get(usize::from(dag.owner_id))
            .is_some_and(|owner| {
                declarations.contains(&owner.origin())
                    && checked.types.taint(dag.root.ty) != Taint::Public
            })
        {
            let owner = &checked.owners[usize::from(dag.owner_id)];
            diagnostics.push(CompilerDiagnostic::error(
                "E507",
                &program.modules[owner.module].path,
                span(&owner.node),
                "secret-bearing values are forbidden in Mod output",
            ));
        }
    }
    diagnostics
}

fn compact_owners(checked: &mut Checked, keep: &BTreeSet<u16>) {
    let relocated: BTreeMap<_, _> = keep.iter().copied().zip(0..).collect();
    let mut old = 0..;
    checked
        .owners
        .retain(|_| old.next().is_some_and(|id| keep.contains(&id)));

    let mut dags = BTreeMap::new();
    let mut old_dag = 0..;
    let mut next_dag = 0..;
    checked.dags.retain_mut(|dag| {
        let index = old_dag.next();
        let Some(&owner) = relocated.get(&dag.owner_id) else {
            return false;
        };
        dag.owner_id = owner;
        if let Some((old, new)) = index.zip(next_dag.next()) {
            dags.insert(old, new);
        }
        true
    });
    checked.bindings.retain_mut(|binding| {
        let Some((&owner, &dag)) = relocated.get(&binding.owner).zip(dags.get(&binding.dag)) else {
            return false;
        };
        binding.owner = owner;
        binding.dag = dag;
        true
    });
    checked.survivors.retain_mut(|survivor| {
        let Some(&owner) = relocated.get(&survivor.owner) else {
            return false;
        };
        survivor.owner = owner;
        true
    });
    checked.emit_sources.retain_mut(|(dag, ..)| {
        let Some(&id) = dags.get(dag) else {
            return false;
        };
        *dag = id;
        true
    });
    checked.skin_luts = std::mem::take(&mut checked.skin_luts)
        .into_iter()
        .filter_map(|(id, mut lut)| {
            let owner = *relocated.get(&id)?;
            for guard in lut.rows.iter_mut().flatten() {
                guard.dag = *dags.get(&guard.dag)?;
            }
            Some((owner, lut))
        })
        .collect();
    checked.recursion_depths = std::mem::take(&mut checked.recursion_depths)
        .into_iter()
        .filter_map(|(id, depth)| Some((*relocated.get(&id)?, depth)))
        .collect();

    fn relocate<T>(items: &mut BTreeMap<(u16, u32), T>, owners: &BTreeMap<u16, u16>) {
        *items = std::mem::take(items)
            .into_iter()
            .filter_map(|((id, span), value)| Some(((*owners.get(&id)?, span), value)))
            .collect();
    }
    relocate(&mut checked.component_calls, &relocated);
    checked.component_calls.retain(|_, callee| {
        let Some(&owner) = relocated.get(callee) else {
            return false;
        };
        *callee = owner;
        true
    });
    relocate(&mut checked.output_reads, &relocated);
    relocate(&mut checked.component_parameters, &relocated);
    relocate(&mut checked.state_types, &relocated);
    relocate(&mut checked.loop_slots, &relocated);
    relocate(&mut checked.fill_arguments, &relocated);
    relocate(&mut checked.context_records, &relocated);
    relocate(&mut checked.choreography_states, &relocated);
    relocate(&mut checked.emit_targets, &relocated);
    relocate(&mut checked.event_bindings, &relocated);
    relocate(&mut checked.event_signatures, &relocated);
    relocate(&mut checked.event_forwards, &relocated);
    relocate(&mut checked.forwarded_events, &relocated);
    relocate(&mut checked.skin_spreads, &relocated);
    relocate(&mut checked.host_slot_nodes, &relocated);
    for sites in [&mut checked.secret_hosts, &mut checked.named_emits] {
        *sites = std::mem::take(sites)
            .into_iter()
            .filter_map(|(id, span)| Some((*relocated.get(&id)?, span)))
            .collect();
    }
}
