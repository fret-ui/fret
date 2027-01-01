//! Pure-HIR host attachment presence across compiled entry templates and slot projections.
use super::*;
use crate::HostSlotPresence;

type Attachments = BTreeMap<String, HostSlotPresence>;
// An entry with no attachments still suppresses the fallback. A conditional
// supply also admits the fallback, so both arms participate in presence.
type Fills = BTreeMap<String, (Attachments, bool)>;
fn guarded(body: &BodyHir, block: Block) -> bool {
    body.block(block)
        .unwrap_or_default()
        .iter()
        .any(|s| matches!(s, HirStmt::Expr(_)))
}

pub(super) fn entry_host_slots(
    resolver: &mut HirResolver<'_>,
    image: &Image,
    built_templates: &[BuiltOwner],
    public_mounts: &BTreeMap<String, OwnerId>,
) -> BTreeMap<(String, String), HostSlotPresence> {
    let mut owners = BTreeMap::new();
    let mut origin_to_root_owner = BTreeMap::new();
    for comp in built_templates {
        let rank = image
            .owner_ranks
            .get(&comp.id)
            .copied()
            .unwrap_or(usize::MAX);
        owners.insert(comp.id, (comp.origin, rank));
        if image.projections.get(&rank).is_none_or(|p| p.depth == 0) {
            origin_to_root_owner.entry(comp.origin).or_insert(comp.id);
        }
    }

    let mut collector = Collector {
        resolver,
        image,
        owners,
        templates: BTreeMap::new(),
        active: BTreeSet::new(),
    };

    let mut result = BTreeMap::new();
    for (mount_name, &origin) in public_mounts {
        let Some(&owner_id) = origin_to_root_owner.get(&origin) else {
            continue;
        };
        let attachments = collector.template(owner_id, Fills::new());
        for (key, presence) in attachments {
            result.insert((mount_name.clone(), key), presence);
        }
    }
    result
}

struct Collector<'a, 'u> {
    resolver: &'a mut HirResolver<'u>,
    image: &'a Image,
    owners: BTreeMap<u16, (OwnerId, usize)>,
    templates: BTreeMap<u16, BTreeMap<Fills, Attachments>>,
    active: BTreeSet<u16>,
}

impl Collector<'_, '_> {
    fn template(&mut self, owner: u16, fills: Fills) -> Attachments {
        if let Some(attachments) = self
            .templates
            .get(&owner)
            .and_then(|calls| calls.get(&fills))
        {
            return attachments.clone();
        }
        let Some(&(origin, rank)) = self.owners.get(&owner) else {
            return Attachments::new();
        };
        if !self.active.insert(owner) {
            return Attachments::new();
        }
        let attachments = if let Some((_, _, body)) = self.resolver.universe.body(origin) {
            if let Some(root_body) = sema::component::component_body_block(body) {
                self.visit_block(origin, body, rank, root_body, &fills)
            } else {
                Attachments::new()
            }
        } else {
            Attachments::new()
        };
        self.active.remove(&owner);
        self.templates
            .entry(owner)
            .or_default()
            .insert(fills, attachments.clone());
        attachments
    }

    fn visit_block(
        &mut self,
        origin: OwnerId,
        body: &BodyHir,
        rank: usize,
        block: Block,
        fills: &Fills,
    ) -> Attachments {
        let Some(stmts) = body.block(block) else {
            return Attachments::new();
        };
        self.visit_stmts(origin, body, rank, stmts, fills)
    }

    fn visit_stmts(
        &mut self,
        origin: OwnerId,
        body: &BodyHir,
        rank: usize,
        stmts: &[HirStmt],
        fills: &Fills,
    ) -> Attachments {
        let mut combined = Attachments::new();
        for &stmt in stmts {
            let next = self.visit_stmt(origin, body, rank, stmt, fills);
            merge_sequence(&mut combined, next);
        }
        combined
    }

    fn visit_stmt(
        &mut self,
        origin: OwnerId,
        body: &BodyHir,
        rank: usize,
        stmt: HirStmt,
        fills: &Fills,
    ) -> Attachments {
        match stmt {
            HirStmt::Node(node_id) => self.visit_node(origin, body, rank, node_id, fills),
            HirStmt::Slot(slot_id) => {
                let Some(slot) = body.slots().get(slot_id) else {
                    return Attachments::new();
                };
                let name = slot
                    .name
                    .and_then(|k| body.text(k))
                    .unwrap_or_default()
                    .to_owned();
                let active = fills.get(&name);
                if let Some((filled, false)) = active {
                    return filled.clone();
                }
                let fallback = first_scope(body, slot.contract)
                    .map(|fb| self.visit_block(origin, body, rank, fb, fills))
                    .unwrap_or_default();
                if let Some((filled, true)) = active {
                    merge_branches(vec![filled.clone(), fallback])
                } else {
                    fallback
                }
            }
            HirStmt::Forward(fwd_id) => {
                let Some(fwd) = body.forwards().get(fwd_id) else {
                    return Attachments::new();
                };
                if fwd.kind != ForwardKind::Slot {
                    return Attachments::new();
                }
                let outer = fwd
                    .effective_outer
                    .and_then(|k| body.text(k))
                    .unwrap_or_default()
                    .to_owned();
                if let Some((filled, _)) = fills.get(&outer) {
                    return filled.clone();
                }
                if let Some(payload) = first_scope(body, fwd.payload)
                    && let Some(fallback) = first_scope(body, payload)
                {
                    self.visit_block(origin, body, rank, fallback, fills)
                } else {
                    Attachments::new()
                }
            }
            HirStmt::Control(Control::If, if_block) => {
                self.visit_if(origin, body, rank, if_block, fills)
            }
            HirStmt::Control(Control::Match, match_block) => {
                self.visit_match(origin, body, rank, match_block, fills)
            }
            HirStmt::Control(Control::For, for_block) => {
                let mut attachments = if let Some(inner) = first_scope(body, for_block) {
                    self.visit_block(origin, body, rank, inner, fills)
                } else {
                    Attachments::new()
                };
                for presence in attachments.values_mut() {
                    *presence = HostSlotPresence::Conditional;
                }
                attachments
            }
            HirStmt::Control(Control::Scope, inner) => {
                self.visit_block(origin, body, rank, inner, fills)
            }
            _ => Attachments::new(),
        }
    }

    fn visit_node(
        &mut self,
        origin: OwnerId,
        body: &BodyHir,
        rank: usize,
        node_id: NodeId,
        fills: &Fills,
    ) -> Attachments {
        let Some(node) = body.nodes().get(node_id) else {
            return Attachments::new();
        };
        if let Some(callee_rank) = self
            .image
            .projections
            .get(&rank)
            .and_then(|p| p.calls.get(&node_id))
            .copied()
            && let Some(&callee_owner) = self.image.rank_ids.get(&callee_rank)
        {
            let supplied = self.collect_call_fills(origin, body, rank, node, fills);
            return self.template(callee_owner, supplied);
        }

        let mut attachments = if let Some(scope) = first_scope(body, node.children) {
            self.visit_block(origin, body, rank, scope, fills)
        } else {
            Attachments::new()
        };

        if sema::nominal_name(body, node.tag).as_deref() == Some("host_slot")
            && let Some(key) = host_slot_key(self.resolver, origin, body, node)
        {
            attachments.insert(key, HostSlotPresence::Unconditional);
        }
        attachments
    }

    fn collect_call_fills(
        &mut self,
        origin: OwnerId,
        body: &BodyHir,
        rank: usize,
        node: &HirNode,
        upstream: &Fills,
    ) -> Fills {
        let mut supplied = Fills::new();
        let Some(scope) = first_scope(body, node.children) else {
            return supplied;
        };
        let Some(stmts) = body.block(scope) else {
            return supplied;
        };
        let mut default_stmts = Vec::new();
        for stmt in call_items(body, stmts) {
            match stmt {
                HirStmt::Control(Control::Fill(_), fill_block) => {
                    let Some(fill_stmts) = body.block(fill_block) else {
                        continue;
                    };
                    let name = fill_stmts
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Label(k) | HirStmt::Binder(k) => body.text(k),
                            _ => None,
                        })
                        .unwrap_or_default()
                        .to_owned();
                    let Some(fill_body) = first_scope(body, fill_block) else {
                        continue;
                    };
                    let attachments = self.visit_block(origin, body, rank, fill_body, upstream);
                    supplied.insert(name, (attachments, guarded(body, fill_block)));
                }
                HirStmt::Forward(fwd_id) => {
                    if let Some(fwd) = body.forwards().get(fwd_id)
                        && fwd.kind == ForwardKind::Slot
                    {
                        let inner = fwd
                            .inner
                            .and_then(|k| body.text(k))
                            .unwrap_or_default()
                            .to_owned();
                        let outer = fwd
                            .effective_outer
                            .and_then(|k| body.text(k))
                            .unwrap_or_default()
                            .to_owned();
                        let fallback = first_scope(body, fwd.payload)
                            .and_then(|payload| first_scope(body, payload));
                        if fallback.is_some() || upstream.contains_key(&outer) {
                            let mut conditional = guarded(body, fwd.payload);
                            let attachments = match (upstream.get(&outer), fallback) {
                                (Some((active, true)), Some(fb)) => merge_branches(vec![
                                    active.clone(),
                                    self.visit_block(origin, body, rank, fb, upstream),
                                ]),
                                (Some((active, maybe)), _) => {
                                    conditional |= *maybe;
                                    active.clone()
                                }
                                (None, Some(fb)) => {
                                    self.visit_block(origin, body, rank, fb, upstream)
                                }
                                (None, None) => continue,
                            };
                            supplied.insert(inner, (attachments, conditional));
                        }
                    }
                }
                HirStmt::Attr(_)
                | HirStmt::Part(_)
                | HirStmt::Attach(_)
                | HirStmt::Rule(_)
                | HirStmt::Control(Control::On(_), _) => {}
                other => default_stmts.push(other),
            }
        }
        if !default_stmts.is_empty() {
            let attachments = self.visit_stmts(origin, body, rank, &default_stmts, upstream);
            supplied.insert(String::new(), (attachments, false));
        }
        supplied
    }

    fn visit_if(
        &mut self,
        origin: OwnerId,
        body: &BodyHir,
        rank: usize,
        if_block: Block,
        fills: &Fills,
    ) -> Attachments {
        let Some(stmts) = body.block(if_block) else {
            return Attachments::new();
        };
        let pruned = self
            .image
            .projections
            .get(&rank)
            .and_then(|p| p.pruned_ifs.get(&if_block).copied());
        let mut scopes = stmts.iter().filter_map(|s| match *s {
            HirStmt::Control(Control::Scope | Control::Handler, inner) => Some(inner),
            _ => None,
        });
        let _cond = scopes.next();
        let then_scope = scopes.next();
        let else_block = stmts.iter().find_map(|s| match *s {
            HirStmt::Control(Control::Else, inner) => Some(inner),
            _ => None,
        });

        if pruned == Some(true) {
            return then_scope
                .map(|ts| self.visit_block(origin, body, rank, ts, fills))
                .unwrap_or_default();
        }
        if pruned == Some(false) {
            return else_block
                .map(|eb| self.visit_else(origin, body, rank, eb, fills))
                .unwrap_or_default();
        }

        let mut arms = Vec::new();
        arms.push(
            then_scope
                .map(|ts| self.visit_block(origin, body, rank, ts, fills))
                .unwrap_or_default(),
        );
        if let Some(eb) = else_block {
            self.collect_else_arms(origin, body, rank, eb, fills, &mut arms);
        } else {
            arms.push(Attachments::new());
        }
        merge_branches(arms)
    }

    fn visit_else(
        &mut self,
        origin: OwnerId,
        body: &BodyHir,
        rank: usize,
        else_block: Block,
        fills: &Fills,
    ) -> Attachments {
        let Some(stmts) = body.block(else_block) else {
            return Attachments::new();
        };
        for &s in stmts {
            match s {
                HirStmt::Control(Control::Scope | Control::Handler, inner) => {
                    return self.visit_block(origin, body, rank, inner, fills);
                }
                HirStmt::Control(Control::If, nested) => {
                    return self.visit_if(origin, body, rank, nested, fills);
                }
                _ => {}
            }
        }
        Attachments::new()
    }

    fn collect_else_arms(
        &mut self,
        origin: OwnerId,
        body: &BodyHir,
        rank: usize,
        else_block: Block,
        fills: &Fills,
        arms: &mut Vec<Attachments>,
    ) {
        let Some(stmts) = body.block(else_block) else {
            arms.push(Attachments::new());
            return;
        };
        for &s in stmts {
            match s {
                HirStmt::Control(Control::Scope | Control::Handler, inner) => {
                    arms.push(self.visit_block(origin, body, rank, inner, fills));
                    return;
                }
                HirStmt::Control(Control::If, nested) => {
                    arms.push(self.visit_if(origin, body, rank, nested, fills));
                    return;
                }
                _ => {}
            }
        }
        arms.push(Attachments::new());
    }

    fn visit_match(
        &mut self,
        origin: OwnerId,
        body: &BodyHir,
        rank: usize,
        match_block: Block,
        fills: &Fills,
    ) -> Attachments {
        let Some(stmts) = body.block(match_block) else {
            return Attachments::new();
        };
        let mut arms = Vec::new();
        for &stmt in stmts {
            let arm_block = match stmt {
                HirStmt::Control(Control::Arm, inner) | HirStmt::ValueArm(inner) => inner,
                _ => continue,
            };
            let arm_attachments = if let Some(inner) = first_scope(body, arm_block) {
                self.visit_block(origin, body, rank, inner, fills)
            } else {
                Attachments::new()
            };
            arms.push(arm_attachments);
        }
        merge_branches(arms)
    }
}

fn call_items<'a>(body: &'a BodyHir, stmts: &'a [HirStmt]) -> impl Iterator<Item = HirStmt> + 'a {
    let mut pending = vec![stmts.iter()];
    std::iter::from_fn(move || {
        loop {
            match pending.last_mut()?.next().copied() {
                Some(HirStmt::Control(Control::ExportGroup(_), group)) => {
                    pending.push(body.block(group).unwrap_or_default().iter());
                }
                Some(stmt) => return Some(stmt),
                None => {
                    pending.pop();
                }
            }
        }
    })
}

fn first_scope(body: &BodyHir, block: Block) -> Option<Block> {
    body.block(block)?.iter().find_map(|s| match *s {
        HirStmt::Control(Control::Scope, inner) => Some(inner),
        _ => None,
    })
}

fn host_slot_key(
    resolver: &mut HirResolver<'_>,
    origin: OwnerId,
    body: &BodyHir,
    node: &HirNode,
) -> Option<String> {
    let mut key_expr = None;
    let mut has_id = false;
    for &top in body.block(node.children)? {
        let slice = match top {
            HirStmt::Control(Control::Actuals | Control::Scope, inner) => {
                body.block(inner).unwrap_or_default()
            }
            _ => continue,
        };
        for &stmt in slice {
            let HirStmt::Attr(attr_id) = stmt else {
                continue;
            };
            let Some(&HirAttr::Property(Some(name), expr)) = body.attrs().get(attr_id) else {
                continue;
            };
            match body.text(name) {
                Some("key") => key_expr = Some(expr),
                Some("id") => has_id = true,
                _ => {}
            }
        }
    }
    if has_id {
        return None;
    }
    let expr = key_expr?;
    let val = resolver.eval_const_expr(origin, body, expr, &BTreeMap::new(), None)?;
    val.into_string().filter(|s| !s.is_empty())
}

fn merge_sequence(combined: &mut Attachments, next: Attachments) {
    for (key, presence) in next {
        combined
            .entry(key)
            .and_modify(|current| *current = (*current).max(presence))
            .or_insert(presence);
    }
}

fn merge_branches(arms: Vec<Attachments>) -> Attachments {
    let mut iter = arms.into_iter();
    let mut combined = iter.next().unwrap_or_default();
    for arm in iter {
        for (key, presence) in &mut combined {
            *presence = (*presence).min(
                arm.get(key)
                    .copied()
                    .unwrap_or(HostSlotPresence::Conditional),
            );
        }
        for key in arm.into_keys() {
            combined.entry(key).or_insert(HostSlotPresence::Conditional);
        }
    }
    combined
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn export_group_flattens_slot_forwards_in_source_order() -> std::result::Result<(), QueryError>
    {
        let mut db = crate::query::QueryDb::default();
        let file = crate::query::FileId::new(1);
        db.set_source(
            file,
            "@fret(1)\ncomponent Relay() { Leaf { fill content => slot content } }\n".into(),
        );
        let module = db.module_snapshot(file)?;
        let body = module
            .items()
            .items()
            .iter()
            .find_map(|(id, _)| module.hir().body(id))
            .ok_or(QueryError::InconsistentValue)?;
        let group = body
            .stmts()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Control(Control::Scope, block)
                    if body
                        .block(block)
                        .is_some_and(|s| matches!(s, [HirStmt::Forward(_)])) =>
                {
                    Some(block)
                }
                _ => None,
            })
            .ok_or(QueryError::InconsistentValue)?;
        let grouped = [HirStmt::Control(
            Control::ExportGroup(ForwardKind::Slot),
            group,
        )];
        assert!(
            call_items(body, &grouped).eq(body.block(group).unwrap_or_default().iter().copied())
        );
        Ok(())
    }
}
