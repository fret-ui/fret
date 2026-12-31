use fret_core::{
    Direction, NodeKind, NodeStyle, UiTree,
    layout::{AvailableSpace, Length},
    text::{ResolvedTextStyle, TextLayoutCache, TextOverflow, TextStyle},
};

#[test]
fn single_line_ellipsis_reports_zero_min_content_and_truncates_definite_width() {
    use std::num::{NonZeroU16, NonZeroU32};

    use fret_core::{
        layout::{FlexDirection, LayoutPass, ViewportMetrics},
        runtime::TextLeafPayload,
        text::OverflowWrap,
    };

    let sample = "项目资源预览项目资源预览";
    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);

    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text(sample.into()), NodeStyle::default());
    let style = TextStyle::default().with(|style| {
        style.text_overflow = TextOverflow::Ellipsis;
        style.max_lines = NonZeroU32::new(1);
        style.overflow_wrap = OverflowWrap::Anywhere;
    });
    let resolved = ResolvedTextStyle {
        font_size: 16.0,
        direction: style.direction,
        ..style.resolve(Direction::Ltr, None, 16.0)
    };
    let key = (tree.id(), id);

    let min = cache.measure_intrinsic(key, sample, resolved, AvailableSpace::MinContent, 1.0);
    let max = cache.measure_intrinsic(key, sample, resolved, AvailableSpace::MaxContent, 1.0);
    let definite =
        cache.measure_intrinsic(key, sample, resolved, AvailableSpace::Definite(80.0), 1.0);
    assert_eq!(min.0, 0.0);
    assert!(min.1 > 0.0);
    assert_eq!(min.1, max.1);
    assert!(max.0 > 80.0);
    assert!(definite.0 > 0.0 && definite.0 <= 80.0);
    assert_eq!(definite.1, max.1);

    let row = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(80.0);
            style.flex_direction = FlexDirection::Row;
        }),
    );
    let leaf = tree
        .spawn_child(row, NodeKind::Text(sample.into()), NodeStyle::default())
        .unwrap();
    tree.node_mut(leaf)
        .unwrap()
        .set_text_style(Some(
            TextStyle::default().with(|s| s.overflow_wrap = OverflowWrap::Anywhere),
        ))
        .unwrap();
    assert!(tree.set_node_text_leaf_options(
        leaf,
        TextLeafPayload::default().with(|payload| {
            payload.truncate = true;
            payload.max_lines = NonZeroU16::new(1);
        }),
    ));
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([80.0, 100.0]))
            .for_root(row, Default::default())
            .with_text(&mut cache, 1.0),
    );
    let bounds = tree.bounds(leaf).unwrap();
    assert!(bounds.width > 0.0 && bounds.width <= 80.0, "{bounds:?}");
    assert_eq!(bounds.height, max.1);
}
