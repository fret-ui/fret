//! Large, eager lists with repeated labels and distinct counters.
use fret_core::{
    NodeId, NodeKind, NodeStyle, UiTree,
    layout::{FlexDirection, LayoutPass, Length, Overflow, RootSizing, ViewportMetrics},
    text::TextLayoutCache,
};

fn mount_rows(tree: &mut UiTree, list: NodeId) -> NodeId {
    let row = NodeStyle::default().with(|s| {
        s.width = Length::Percent(100.);
        s.height = Length::Px(48.);
        s.flex_shrink = 0.;
    });
    let label = NodeStyle::default().with(|s| {
        s.width = Length::Px(144.);
        s.height = Length::Px(24.);
        s.flex_shrink = 0.;
    });
    let icon = NodeStyle::default().with(|s| {
        s.width = Length::Px(20.);
        s.height = Length::Px(20.);
    });
    let mut last = list;
    for i in 0..3_000 {
        let id = tree.spawn_child(list, NodeKind::Box, row.clone()).unwrap();
        let initials = |n: usize| {
            format!(
                "{}{}",
                char::from(b'A' + (n / 26) as u8),
                char::from(b'A' + (n % 26) as u8)
            )
        };
        for value in [
            initials(i % 132),
            format!("Author {}", initials(i % 208)),
            ["Online", "Idle", "Busy", "Pending"][i % 4].into(),
            "Account".into(),
            format!("{i:04}"),
        ] {
            last = tree
                .spawn_child(id, NodeKind::Text(value.into()), label.clone())
                .unwrap();
        }
        for _ in 0..7 {
            tree.spawn_child(id, NodeKind::Box, icon.clone()).unwrap();
        }
    }
    last
}

#[test]
fn eager_page_remount_and_resizes_reuse_text() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| s.flex_direction = FlexDirection::Column),
    );
    let header = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.height = Length::Px(40.)),
        )
        .unwrap();
    for _ in 0..240 {
        tree.spawn_child(
            header,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(3.);
                s.height = Length::Px(8.);
            }),
        )
        .unwrap();
    }
    let list = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.flex_direction = FlexDirection::Column;
                s.width = Length::Percent(100.);
                s.height = Length::Px(680.);
                s.overflow_y = Overflow::Scroll;
            }),
        )
        .unwrap();
    let mut text = TextLayoutCache::new();
    assert_eq!(text.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    let mut first = None;
    for phase in ["cold", "remount"] {
        let last = mount_rows(&mut tree, list);
        assert_eq!(tree.len(), 39_243);
        let layout = |tree: &mut UiTree, text: &mut TextLayoutCache, width| {
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([width, 720.]))
                    .for_root(root, RootSizing::Surface)
                    .with_text(text, 1.25),
            );
        };
        let before_mount = text.shape_count();
        if phase == "remount" {
            text.track_reshapes(16);
        }
        layout(&mut tree, &mut text, 1280.);
        if phase == "remount" {
            assert_eq!(text.shape_count(), before_mount);
            let (events, overflow) = text.drain_reshapes();
            assert!(!overflow);
            assert_eq!(events.count(), 0);
        }
        let bounds = tree.bounds(last).unwrap();
        assert_eq!(bounds.width, 144.);
        assert_eq!(bounds, *first.get_or_insert(bounds));
        assert_eq!(tree.scroll_limit(list)[1], 143_320.);
        text.track_reshapes(16);
        let before_resize = text.shape_count();
        for step in 1..=12 {
            layout(&mut tree, &mut text, 1280. - step as f32 * 8.);
            assert_eq!(tree.bounds(last), Some(bounds));
        }
        assert_eq!(text.shape_count(), before_resize);
        let (events, overflow) = text.drain_reshapes();
        assert!(!overflow);
        assert_eq!(events.count(), 0);
        if phase == "cold" {
            let rows = tree.children(list).to_vec();
            tree.remove_child_subtrees(list, &rows).unwrap();
        }
    }
}
