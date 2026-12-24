use super::*;

impl Checker<'_> {
    pub(super) fn begin_event_forwards(&mut self, site: Site, body: &ast::ComponentBody) {
        if body
            .syntax()
            .descendants()
            .any(|node| node.kind() == K::ExportOn)
        {
            self.deferred_event_emits.insert(site.owner, Vec::new());
        }
    }

    pub(super) fn finish_event_forwards(
        &mut self,
        site: Site,
        body: &ast::ComponentBody,
        interface: Option<&mut public_interface::ComponentSignature>,
        host_entry: bool,
    ) {
        let Some(pending) = self.deferred_event_emits.remove(&site.owner) else {
            return;
        };
        for (site, env, emit) in pending {
            self.emit_action(site, &env, &emit);
        }
        let explicit: BTreeSet<_> = ast::children::<ast::Event>(body.syntax())
            .map(|event| decl_name(event.syntax()))
            .collect();
        let declarations: BTreeMap<_, _> = self
            .events
            .range((site.owner, String::new())..)
            .take_while(|((owner, _), _)| *owner == site.owner)
            .filter(|((_, name), _)| !explicit.contains(name))
            .map(|((_, name), fields)| (name.clone(), fields.clone()))
            .collect();
        if let Some(interface) = interface {
            for (name, fields) in &declarations {
                let ty = if host_entry {
                    interface
                        .port_order
                        .push((name.clone(), EntryPortKind::Event));
                    match fields.as_slice() {
                        [] => None,
                        [(None, ty)] => Some(*ty),
                        _ => {
                            let named = fields
                                .iter()
                                .filter_map(|(name, ty)| Some((name.as_ref()?.clone(), *ty)));
                            let result = self
                                .checked
                                .types
                                .anonymous(NominalTypeKind::Struct, named.collect());
                            self.type_result(result, site, body.syntax())
                        }
                    }
                } else {
                    None
                };
                interface.events.insert(name.clone(), (fields.clone(), ty));
            }
        }
        self.checked
            .forwarded_events
            .insert((site.owner, body.syntax().range().start), declarations);
    }

    pub(super) fn forward_events(
        &mut self,
        site: Site,
        body: &ast::NodeBody,
        callee: Option<u16>,
        handled: &mut BTreeSet<String>,
    ) {
        for forwarding in body.exported_events() {
            let Some(outer) = forwarding.name().map(|name| key(&name)) else {
                continue;
            };
            let Some(inner) = forwarding.inner_event().map(|name| key(&name)) else {
                continue;
            };
            let node = forwarding.syntax();
            let Some(callee) = callee else {
                self.error(
                    site,
                    node,
                    "E408",
                    "export on requires a child component call",
                );
                continue;
            };
            let Some(fields) = self.events.get(&(callee, inner.clone())).cloned() else {
                self.error(
                    site,
                    node,
                    "E408",
                    format!("unknown component event `{inner}`"),
                );
                continue;
            };
            if !handled.insert(inner.clone()) {
                self.error(
                    site,
                    node,
                    "E207",
                    format!("duplicate event handler `{inner}`"),
                );
                continue;
            }
            let outer_key = (site.owner, outer.clone());
            if let Some(known) = self.events.get(&outer_key) {
                if *known != fields {
                    self.error(site, node, "E408", format!("forwarded event `{outer}` must match its other declarations exactly, including payload names, types, and Secret qualifiers"));
                    continue;
                }
            } else {
                self.events.insert(outer_key, fields.clone());
            }
            let mut captures = Vec::new();
            for (ordinal, (name, ty)) in fields.into_iter().enumerate() {
                let Some(slot) = self.alloc_slot(site, node, OP_LOAD_PARAM) else {
                    break;
                };
                self.emit_value(
                    site,
                    node,
                    &outer,
                    load(ty, OP_LOAD_PARAM, slot, 0),
                    u16::try_from(ordinal).ok(),
                );
                captures.push((name, slot));
            }
            self.checked.event_forwards.insert(
                (site.owner, node.range().start),
                EventForward { fields: captures },
            );
        }
    }
}
