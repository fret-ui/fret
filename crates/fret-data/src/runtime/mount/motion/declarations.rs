use super::*;
use crate::{BlueprintEntry, PropExpr};
use fret_core::NodeId;

#[derive(Debug)]
pub(super) struct Declaration {
    pub(super) conflicts_with_flip: bool,
    site: ([u8; 16], u16, usize),
    name: &'static str,
    entries: Arc<[BlueprintEntry]>,
}

impl Projection {
    pub(super) fn record_declaration(
        &mut self,
        owner: &Owner,
        track: &MotionTrack,
        index: usize,
        input: &Inputs<'_>,
        node: &Retained,
        tree: &mut vm::Scratch<'_>,
    ) {
        let name = if track.transition() {
            "transition"
        } else {
            "animation"
        };
        let (bundle, _) = input.image();
        // Only source-free DAGs are exposed. Reuse their immutable projection
        // before constructing string values for the transition property.
        let site = (bundle.header().content_blake3_128, owner.id, index);
        if let Some(cached) = node
            .motion
            .as_ref()
            .and_then(|old| old.declarations.iter().find(|decl| decl.site == site))
        {
            self.declarations.push(Declaration {
                site,
                name,
                entries: Arc::clone(&cached.entries),
                conflicts_with_flip: cached.conflicts_with_flip,
            });
            return;
        }
        let entries: SmallVec<[_; 8]> = owner
            .directive_bindings(index)
            .filter(|binding| {
                bundle
                    .dag(binding.dag)
                    .is_some_and(|dag| dag.sources().next().is_none())
            })
            .filter_map(|binding| {
                let (_, key) = bundle.string(binding.name)?.split_once(':')?;
                let value = if name == "transition" && key == "prop" {
                    UiValue::from(AnimProp::from_dot_hash(track.key)?.as_str())
                } else {
                    vm::evaluate_in_with(bundle, binding.dag, input, tree, |result, tree| {
                        result.value().to_owned_value(tree).ok()
                    })
                    .ok()
                    .flatten()?
                };
                Some(BlueprintEntry {
                    name: (!key.is_empty()).then(|| key.into()),
                    value: PropExpr::Literal(value),
                    span: Default::default(),
                })
            })
            .collect();
        let entries =
            node.motion
                .as_ref()
                .and_then(|previous| {
                    previous.declarations.iter().find(|item| {
                        item.name == name && item.entries.as_ref() == entries.as_slice()
                    })
                })
                .map_or_else(
                    || Arc::from(entries.into_vec()),
                    |item| Arc::clone(&item.entries),
                );
        self.declarations.push(Declaration {
            site,
            name,
            entries,
            conflicts_with_flip: track.conflicts_with_flip(),
        });
    }
}

impl super::super::MountedBundle {
    /// Returns applicable motion or cue declarations in authored order.
    pub fn style_declarations<'a>(
        &'a self,
        node: NodeId,
        name: &'a str,
    ) -> impl Iterator<Item = &'a [BlueprintEntry]> + 'a {
        let name = name.strip_prefix('@').unwrap_or(name);
        self.live_node_index(node)
            .and_then(|index| self.bundle.nodes[index].motion.as_deref())
            .into_iter()
            .flat_map(|motion| &motion.declarations)
            .filter_map(move |item| (item.name == name).then_some(item.entries.as_ref()))
    }
}
