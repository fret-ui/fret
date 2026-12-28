use fret_core::{
    NodeId, NodeKind, NodeStyle, UiTree,
    layout::{AxisSizing, Length, Position},
};

/// Keep the authored template and the host attachment stable. Only the decorative
/// layer grows, and each recycled row reuses its high-water mark of strokes.
pub(in crate::runtime) fn project_guides(
    tree: &mut UiTree,
    layer: NodeId,
    step: f32,
    spans: impl Iterator<Item = (usize, f32)>,
) {
    let Some(ink) = tree.style(layer).map(|style| style.text_color) else {
        return;
    };
    let mut used = 0;
    for (depth, end) in spans {
        let stroke = if let Some(&node) = tree.children(layer).get(used) {
            node
        } else {
            let Ok(node) = tree.spawn_child(layer, NodeKind::Box, NodeStyle::default()) else {
                return;
            };
            node
        };
        let start = Length::Px((depth as f32 + 0.5) * step - 0.5);
        let height = Some(AxisSizing::Length(Length::Percent(100.0 * end)));
        if tree.style(stroke).is_some_and(|style| {
            style.inset.start != start || style.h != height || style.background != ink
        }) {
            let _ = tree.node_mut(stroke).and_then(|mut node| {
                node.edit_style(|style| {
                    style.position = Position::Absolute;
                    style.inset.start = start;
                    style.inset.top = Length::Px(0.0);
                    style.w = Some(AxisSizing::Length(Length::Px(1.0)));
                    style.h = height;
                    style.background = ink;
                })
            });
        }
        tree.set_control_hidden(stroke, false);
        used += 1;
    }
    for index in used..tree.children(layer).len() {
        let stroke = tree.children(layer)[index];
        tree.set_control_hidden(stroke, true);
    }
}
