use fret_core::text::{RichInlineBinding, RichInlineCatalog, RichTokenVisual};
use fret_data::UiValue;
use fret_render::Color;

fn structured(settings: impl IntoIterator<Item = UiValue>) -> UiValue {
    let row = [UiValue::U64(1), UiValue::F64(20.0), UiValue::F64(12.0)]
        .into_iter()
        .chain(settings)
        .collect::<Vec<_>>();
    UiValue::Object(
        [
            ("@rich-text".into(), UiValue::Str("a\u{fffc}b".into())),
            ("alt".into(), UiValue::Str("a Map b".into())),
            (
                "boxes".into(),
                UiValue::List([UiValue::List(row.into())].into()),
            ),
        ]
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>()
        .into(),
    )
}

#[test]
fn mounted_structured_inline_bindings_update_paint_without_relayout() {
    use fret_core::{DirtyFlags, UiTree};

    let bundle = fret_data::runtime::FretBundle::compile_single_module(
        "@fret(1)\nexport component Main() { rich_text &label(rich([span(\"Open\")])) }",
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = fret_data::DataStore::new();
    let mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let node = mount.named_node("label").unwrap();
    let value = structured([UiValue::I64(7)]);
    let keycap = |caption: &str| RichTokenVisual::Keycap {
        caption: caption.into(),
        fill: Color::BLACK,
        ink: Color::WHITE,
    };
    let mut catalog = RichInlineCatalog::default();
    catalog.register(
        "map",
        RichInlineBinding::new([20.0, 12.0], "Map", keycap("M")).unwrap(),
    );
    assert!(
        mount
            .set_structured_rich_text(&mut tree, node, &value, &catalog, &[Some("map")])
            .unwrap()
    );
    assert_eq!(
        tree.semantic_node(node).unwrap().label.as_deref(),
        Some("a Map b")
    );
    tree.clear_dirty();
    assert!(catalog.set_visual("map", keycap("View")));
    assert!(
        mount
            .set_structured_rich_text(&mut tree, node, &value, &catalog, &[Some("map")])
            .unwrap()
    );
    assert_eq!(tree.dirty_flags(node), DirtyFlags::PAINT);
}
