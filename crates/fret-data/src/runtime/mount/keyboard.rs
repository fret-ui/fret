use std::{collections::BTreeMap, sync::Arc};

use fret_core::input::{ContextSlotValue, KeyBinding, KeyChord, KeyRoutePolicy};
use fret_loader::blake3_64;
use smol_str::SmolStr;

use super::{BundleError, DataStore, MountedBundle, UiTree, UiValue, events, rom, style, vm};

impl MountedBundle {
    pub(super) fn install_shortcuts(
        &self,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<(), BundleError> {
        let shortcuts = self.prepare_shortcuts(tree, store)?;
        self.publish_shortcuts(tree, shortcuts);
        Ok(())
    }

    pub(super) fn prepare_shortcuts(
        &self,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<Vec<KeyBinding>, BundleError> {
        let mut shortcuts = Vec::new();
        for owner in self
            .bundle
            .rom
            .globals
            .iter()
            .map(|id| &self.bundle.rom.owners[id])
        {
            if owner.records[0].tag != rom::KEYMAP {
                continue;
            }
            'shortcut: for record in owner.records.iter().filter(|record| {
                record.tag == rom::DIRECTIVE_ATTACHMENT
                    && self.bundle.program.string(record.symbol) == Some("shortcut")
            }) {
                let mut values = BTreeMap::new();
                let mut fields = BTreeMap::new();
                for binding in owner.refs(record) {
                    let name = self
                        .bundle
                        .program
                        .string(binding.name)
                        .ok_or(rom::INVALID)?;
                    let field = name.strip_prefix("argument:");
                    let payload = field.is_some() || name == "positional";
                    let input = style::Inputs::app(self, store, None, None, None);
                    let value = vm::evaluate_with(
                        &self.bundle.program,
                        binding.dag,
                        &input,
                        tree,
                        |result, tree| match payload {
                            true => events::host_action_value(
                                result.value(),
                                &self.bundle.record_fields,
                                tree,
                            ),
                            false => events::host_value(
                                result.value(),
                                &self.bundle.record_fields,
                                tree,
                                0,
                            )
                            .ok_or(vm::VmFault::Type),
                        },
                    );
                    let value = match value {
                        Ok(Ok(value)) => value,
                        _ if payload => continue 'shortcut,
                        _ => return Err(rom::INVALID.into()),
                    };
                    if let Some(field) = field {
                        fields.insert(SmolStr::new(field), value);
                    } else {
                        values.insert(name, value);
                    }
                }
                let key = values
                    .get("action")
                    .and_then(UiValue::as_str)
                    .ok_or(rom::INVALID)?;
                let Some(action) = self
                    .bundle
                    .bus
                    .actions
                    .values()
                    .copied()
                    .find(|&id| store.action_interner().resolve(id) == Some(key))
                else {
                    continue;
                };
                let chord = values
                    .get("chord")
                    .and_then(UiValue::as_str)
                    .ok_or(rom::INVALID)?;
                let strokes = chord
                    .split_whitespace()
                    .map(crate::patch::keymap::parse_stroke)
                    .collect::<Option<Vec<_>>>()
                    .ok_or(rom::INVALID)?;
                let mut binding =
                    KeyBinding::new(KeyChord::new(strokes).ok_or(rom::INVALID)?, action)
                        .with_args(if fields.is_empty() {
                            values.remove("positional")
                        } else {
                            Some(UiValue::from(fields))
                        })
                        .with_allow_in_text_input(
                            values.get("allow_in_text_input") == Some(&UiValue::Bool(true)),
                        );
                if let Some(&UiValue::U64(route)) = values.get("route") {
                    let policy = match route {
                        h if h == blake3_64(b"hover_then_focus") => KeyRoutePolicy::HoverThenFocus,
                        h if h == blake3_64(b"scope") => KeyRoutePolicy::Scope,
                        h if h == blake3_64(b"window") => KeyRoutePolicy::Window,
                        h if h == blake3_64(b"global") => KeyRoutePolicy::Global,
                        _ => KeyRoutePolicy::Focus,
                    };
                    binding = binding.with_route(policy);
                }
                shortcuts.push(binding);
            }
        }
        Ok(shortcuts)
    }

    pub(super) fn publish_shortcuts(&self, tree: &mut UiTree, shortcuts: Vec<KeyBinding>) {
        tree.install_owned_keymap(
            self.bundle.root,
            shortcuts,
            Arc::downgrade(&self.host.lifetime),
        );
    }

    pub(super) fn refresh_command_context(
        &self,
        index: usize,
        tree: &mut UiTree,
        store: &DataStore,
        present: bool,
    ) {
        let node = &self.bundle.nodes[index];
        let mut context = smallvec::SmallVec::<[_; 2]>::new();
        if present {
            for prop in node.props() {
                let Some(name) = self.bundle.program.string(prop.binding.name) else {
                    continue;
                };
                if let Some(key) = name.strip_prefix("@command_context:") {
                    if style::gates_pass(self, &prop.guards, store, tree, index) {
                        let input = style::Inputs::app(
                            self,
                            store,
                            Some(node.prop_instance(prop)),
                            Some(index),
                            Some(tree),
                        );
                        if let Some(value) =
                            style::owned(&self.bundle.program, prop.binding, &input, tree)
                        {
                            context.push((key.into(), ContextSlotValue::Value(value)));
                        }
                    }
                } else if let Some(key) = name.strip_prefix("@command_mask:")
                    && style::gates_pass(self, &prop.guards, store, tree, index)
                {
                    context.push((key.into(), ContextSlotValue::Mask));
                }
            }
        }
        tree.set_owned_command_context_slots(
            node.node,
            context,
            Arc::downgrade(&self.host.lifetime),
        );
    }
}
