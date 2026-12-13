use fret_core::{
    NodeKind, NodeStyle, UiTree,
    layout::{LayoutPass, Length, ViewportMetrics},
};

#[test]
fn default_layout_tracks_changed_surface_geometry_and_visual_dirtiness() {
    let mut tree = UiTree::new();
    let [left, right] = [(); 2].map(|()| {
        tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(60.0);
                style.height = Length::Px(40.0);
            }),
        )
    });
    let pass = || LayoutPass::new(ViewportMetrics::new([240.0, 180.0]));
    tree.layout(pass());
    let [left_revision, right_revision] = [left, right].map(|root| {
        assert!(tree.has_dirty_surface_visuals(root));
        tree.surface_geometry_revision(root)
    });
    assert_ne!(left_revision, 0);
    assert_ne!(right_revision, 0);
    tree.clear_dirty();
    assert!(!tree.has_dirty_surface_visuals(left));
    tree.node_mut(left)
        .unwrap()
        .edit_style(|style| style.width = Length::Px(90.0))
        .unwrap();
    tree.layout(pass());
    assert!(tree.has_dirty_surface_visuals(left));
    assert_ne!(tree.surface_geometry_revision(left), left_revision);
    assert_eq!(tree.surface_geometry_revision(right), right_revision);
}
