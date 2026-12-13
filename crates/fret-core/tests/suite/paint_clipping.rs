use fret_core::{
    NodeKind, UiTree,
    paint::{PaintCache, extract_draw_list_unobserved},
    text::TextLayoutCache,
};
use fret_render::{Color, DrawCmd, DrawList, Rect};

#[test]
fn icon_stroke_can_enter_the_clip_from_outside_its_content_box() {
    use fret_core::layout::Overflow;
    use fret_render::{GlyphRunSource, Icon, IconPath, IconStyle};

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        fret_core::NodeStyle::default().with(|style| {
            style.overflow_x = Overflow::Clip;
            style.overflow_y = Overflow::Clip;
        }),
    );
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 20.0, 20.0))
        .unwrap();
    let icon = Icon::new([IconPath::new("M0 0V24", IconStyle::Stroke { width: 4.0 })]);
    let node = tree
        .spawn_child(
            root,
            NodeKind::Icon(icon),
            fret_core::NodeStyle::default().with(|style| {
                style.text_color = Color::WHITE;
            }),
        )
        .unwrap();
    tree.node_mut(node)
        .unwrap()
        .set_bounds(Rect::new(20.25, 0.0, 12.0, 12.0))
        .unwrap();
    let mut text = TextLayoutCache::new();
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();
    extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.5, &mut list);
    assert!(matches!(
        list.commands(),
        [
            DrawCmd::PushClip(_),
            DrawCmd::GlyphRun {
                source: GlyphRunSource::Icon { .. },
                ..
            },
            DrawCmd::PopClip,
        ]
    ));

    tree.node_mut(node)
        .unwrap()
        .set_bounds(Rect::new(24.0, 0.0, 12.0, 12.0))
        .unwrap();
    extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.5, &mut list);
    assert!(list.icons().is_empty());
}
