//! Store paths for the immutable values selected by the bundle token cascade.

use fret_core::{ModRuntimeId, NodeId};
use rustc_hash::FxHashMap;

use super::{DataStore, FretBundle, MountedBundle, PathId, UiValue, pools::Token, style::Inputs};
use crate::store::MountToken;

type Address = (u16, u16);
type Samples = FxHashMap<(Address, Token), PathId>;

#[derive(Default)]
pub(super) struct Readbacks {
    app: Samples,
    mods: FxHashMap<ModRuntimeId, Samples>,
    pub(super) dirty: bool,
}

impl Readbacks {
    pub(super) fn reset(&mut self) {
        self.app.clear();
        self.mods.clear();
        self.dirty = false;
    }
}

impl MountedBundle {
    pub(super) fn has_token_readbacks(&self) -> bool {
        !self.bundle.pools.token_names.is_empty()
    }

    pub(crate) fn token_path(&self, store: &DataStore, node: NodeId, name: &str) -> Option<PathId> {
        let index = if node == self.bundle.root {
            None
        } else {
            Some(self.live_node_index(node)?)
        };
        let address = *self
            .bundle
            .pools
            .token_names
            .get(name.trim_start_matches('$'))?;
        let inputs = Inputs::app(self, store, None, index, None);
        let (value, _, pools) = inputs.token(address.0, address.1)?;
        let samples = if std::ptr::eq(pools, self.bundle.pools.as_ref()) {
            &self.scratch.token_readbacks.app
        } else {
            let id = self
                .host
                .mods
                .iter()
                .find(|layer| std::ptr::eq(pools, &layer.pools))?
                .id;
            self.scratch.token_readbacks.mods.get(&id)?
        };
        samples.get(&(address, value)).copied()
    }

    pub(super) fn refresh_token_readbacks(&mut self, store: &mut DataStore, owner: MountToken) {
        self.scratch.token_readbacks.dirty = false;
        if !self.has_token_readbacks() {
            return;
        }
        let values = self
            .bundle
            .pools
            .tokens
            .iter()
            .map(|(&address, &value)| (address, value))
            .chain(self.bundle.pools.themes.values().flat_map(|theme| {
                let schema = theme.schema;
                theme
                    .values
                    .iter()
                    .map(move |(&slot, &value)| ((schema, slot), value))
            }));
        refresh_samples(
            &mut self.scratch.token_readbacks.app,
            store,
            owner,
            &self.bundle.program,
            values,
        );
        for layer in self.host.mods.iter().filter(|layer| layer.active) {
            let values = layer
                .pools
                .themes
                .values()
                .filter(|theme| theme.schema == 2)
                .flat_map(|theme| &theme.values)
                .filter_map(|(slot, &value)| Some((*layer.imports.get(slot)?, value)));
            refresh_samples(
                self.scratch
                    .token_readbacks
                    .mods
                    .entry(layer.id)
                    .or_default(),
                store,
                owner,
                &layer.bundle,
                values,
            );
        }
        self.scratch.token_readbacks.mods.retain(|id, paths| {
            if self
                .host
                .mods
                .iter()
                .any(|layer| layer.active && layer.id == *id)
            {
                return true;
            }
            for path in paths.values() {
                store.retire_instance_path(owner, *path);
            }
            false
        });
    }
}

fn refresh_samples(
    old: &mut Samples,
    store: &mut DataStore,
    owner: MountToken,
    bundle: &FretBundle,
    values: impl Iterator<Item = (Address, Token)>,
) {
    let mut next = Samples::default();
    for key in values {
        if let std::collections::hash_map::Entry::Vacant(entry) = next.entry(key) {
            let value = token_value(bundle, key.1);
            let path = if let Some(path) = old.remove(&key) {
                if store.get(path) != Some(&value) {
                    store.set_bundle_sample_slot(path, Some(value));
                }
                Some(path)
            } else {
                store.allocate_bundle_readback(owner, value)
            };
            if let Some(path) = path {
                entry.insert(path);
            }
        }
    }
    for path in old.drain().map(|(_, path)| path) {
        store.retire_instance_path(owner, path);
    }
    *old = next;
}

fn token_value(bundle: &FretBundle, token: Token) -> UiValue {
    let bits = token.bits();
    match token.tag {
        0 => UiValue::Color(super::vm::straight_color(token.words.map(f32::from_bits))),
        2 | 4..=7 => UiValue::F64(f64::from_bits(bits)),
        3 => UiValue::I64(bits as i64),
        8 => UiValue::Bool(bits != 0),
        9 => bundle
            .string(token.words[0])
            .map_or(UiValue::Null, UiValue::from),
        // Lengths, asset references, enum discriminants and text styles use
        // the same packed representation as bundle VM storage.
        _ => UiValue::U64(bits),
    }
}
