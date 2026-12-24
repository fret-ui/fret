use super::*;

pub(super) const SURFACE: UiSurface = UiSurface::ScreenOverlay {
    width: 160.,
    height: 120.,
    scale_factor: 1.,
};

pub(super) fn port(tree: &mut UiTree, root: NodeId, count: usize) -> NodeId {
    let id = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(60.);
                s.height = Length::Px(60.);
                s.flex_direction = FlexDirection::Column;
                s.overflow_y = Overflow::Scroll;
                s.clip_children = true;
                s.flex_shrink = 0.;
            }),
        )
        .unwrap();
    for i in 0..count {
        tree.spawn_child(
            id,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(60.);
                s.height = Length::Px(20.);
                s.flex_shrink = 0.;
                s.background = if i % 2 == 0 {
                    Color::WHITE
                } else {
                    Color::BLACK
                };
            }),
        )
        .unwrap();
    }
    id
}

pub(super) fn layout(tree: &mut UiTree) {
    tree.layout(LayoutPass::new(ViewportMetrics::new([160., 120.])));
}

pub(super) struct Overlay;
impl PaintOverlay for Overlay {
    fn bounds(&self, _: NodeId, _: Rect) -> Option<Rect> {
        None
    }
    fn paint(&mut self, _: &UiTree, _: PaintOverlayContext, _: &mut DrawList) {}
}
