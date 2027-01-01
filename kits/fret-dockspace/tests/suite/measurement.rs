use fret_core::{
    Direction,
    text::{ResolvedTextStyle, TextLayoutCache, TextStyle},
};
use fret_dockspace::{
    TabLabelMeasurer, TabTextNodes,
    dockspace::{ItemId, TabKey, TabMemberInfo},
};

#[test]
fn title_style_font_revision_and_scale_reshape_the_same_node() {
    let mut text = TextLayoutCache::new();
    assert!(
        text.register_font_bytes(include_bytes!(
            "../../../fret-test/tests/fixtures/FiraMono-subset.ttf"
        )) > 0
    );
    text.track_reshapes(8);
    let mut nodes = TabTextNodes::new();
    let item = ItemId::const_new::<1>();
    let member = TabMemberInfo {
        key: TabKey::Item(item),
        item: Some(item),
        layout_title: None,
        visible: true,
        selected: true,
        pinned: false,
    };
    let authored = TextStyle::default().with(|style| style.font_family = "Fira Mono".into());
    let style = authored.resolve(Direction::Ltr, None, 16.0);
    let measure_and_paint = |text: &mut TextLayoutCache, nodes: &mut TabTextNodes, title: &str| {
        nodes.set_title(item, title);
        let mut measurer = TabLabelMeasurer::new(text, nodes, style, 1.0);
        let width = measurer.tab_width(&member);
        assert!(width > 0.0);
        assert_eq!(measurer.tab_width(&member), width);
        let measured_keys = text.drain_reshapes().0.collect::<Vec<_>>();
        assert_eq!(measured_keys.len(), 1);
        let node_key = measured_keys[0];
        assert!(text.glyphs(node_key, title, style, None, 1.0).is_none());
        let mut measurer = TabLabelMeasurer::new(text, nodes, style, 1.0);
        let first_glyph = measurer.glyphs(&member)[0].key;
        assert_eq!(measurer.glyphs(&member)[0].key, first_glyph);
        let cached = text.glyphs(node_key, title, style, None, 1.0).unwrap();
        assert_eq!(cached[0].key, first_glyph);
        (width, node_key, first_glyph)
    };
    // First paint borrows the short title's measured shape from the content cache.
    let (width, node_key, first_glyph) = measure_and_paint(&mut text, &mut nodes, "Tab");
    assert_eq!(text.shape_count(), 1);
    assert_eq!(text.drain_reshapes().0.count(), 0);

    nodes.set_title(item, "A longer tab title");
    let wider = TabLabelMeasurer::new(&mut text, &mut nodes, style, 1.0).tab_width(&member);
    assert!(wider > width);
    assert_eq!(text.drain_reshapes().0.collect::<Vec<_>>(), [node_key]);

    let large = ResolvedTextStyle {
        font_size: 24.0,
        ..style
    };
    assert!(TabLabelMeasurer::new(&mut text, &mut nodes, large, 1.0).tab_width(&member) > wider);
    assert_eq!(text.drain_reshapes().0.collect::<Vec<_>>(), [node_key]);

    let _ = text.font_collection_mut();
    TabLabelMeasurer::new(&mut text, &mut nodes, large, 1.0).tab_width(&member);
    assert_eq!(text.drain_reshapes().0.collect::<Vec<_>>(), [node_key]);

    let scaled = TabLabelMeasurer::new(&mut text, &mut nodes, large, 2.0).glyphs(&member)[0].key;
    assert!(scaled.size_px_q4 > first_glyph.size_px_q4);
    assert_eq!(text.drain_reshapes().0.collect::<Vec<_>>(), [node_key]);

    nodes.remove(&mut text, member.key);
    nodes.set_title(item, "Tab");
    TabLabelMeasurer::new(&mut text, &mut nodes, style, 1.0).tab_width(&member);
    let new_keys = text.drain_reshapes().0.collect::<Vec<_>>();
    assert_eq!(new_keys.len(), 1);
    assert_eq!(new_keys[0].0, node_key.0);
    assert_ne!(new_keys[0].1, node_key.1);

    // Beyond the short-label cache only metrics survive measurement. First paint
    // must then shape once on the measured node, and subsequent paint must reuse it.
    nodes.remove(&mut text, member.key);
    let (long_width, long_key, _) = measure_and_paint(&mut text, &mut nodes, &"Tab".repeat(100));
    assert!(long_width > wider);
    assert_eq!(text.drain_reshapes().0.collect::<Vec<_>>(), [long_key]);
}
