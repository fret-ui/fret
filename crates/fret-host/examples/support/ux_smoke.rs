use fret_core::{UiTree, observe::SnapshotMode, semantics::SemanticsRole};

pub fn assert_no_origin_ghost_buttons(tree: &UiTree) {
    for node in tree.snapshot(SnapshotMode::Public).nodes() {
        if node.semantics().role == SemanticsRole::Button
            && tree.eligibility(node.id()).is_painted()
        {
            let bounds = tree
                .visual_bounds(node.id())
                .expect("painted button has bounds");
            assert!(
                bounds.width.is_finite()
                    && bounds.width > 0.0
                    && bounds.height.is_finite()
                    && bounds.height > 0.0,
                "invalid painted button geometry: {:?} {:?} {bounds:?}",
                node.key(),
                node.semantics().label,
            );
        }
    }
}
