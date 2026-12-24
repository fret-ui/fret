use fret_core::{
    NodeKind, NodeStyle, UiTree,
    behaviors::{Layer, LayerKind},
};
use rustc_hash::FxHashSet;

#[test]
fn batch_layer_close_visits_each_direct_dependency_once() {
    for count in [32, 128] {
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut roots = FxHashSet::default();
        for _ in 0..count {
            let root = tree.spawn(NodeKind::Box, NodeStyle::default());
            tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
                surface,
                Layer::new(root, LayerKind::Persistent),
            ))
            .unwrap();
            roots.insert(root);
        }
        let visits = std::cell::Cell::new(0);
        let closing = tree.layers_removed_with(|id| {
            visits.set(visits.get() + 1);
            roots.contains(&id)
        });
        assert_eq!(closing.len(), count);
        assert_eq!(visits.get(), count);
    }
}
