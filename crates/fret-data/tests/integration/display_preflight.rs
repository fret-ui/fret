use fret_core::UiTree;
use fret_data::{
    DataStore, UiValue,
    runtime::{BundleMountOptions, FretBundle},
};

#[test]
fn controller_preflight_observes_the_same_display_properties_as_live_publication() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly expanded: Bool
extern readonly items: List<Int>
skin Card { bg: #abcdef
    opacity: 0.75
    when .hover { bg: #ffffff } }
export component Main() {
    col &table {
        if expanded {
            for n in items key n {
                row(skin: Card, opacity: n == 1 ? 0.5 : 1.0) {
                    text(f"Record {n}", text_align: .end, selectable: false)
                }
            }
        }
    }
}"#,
    )
    .unwrap();
    for capture in [false, true] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let paths = [store.path("expanded"), store.path("items")];
        assert!(store.set(paths[0], false.into()));
        assert!(store.set(paths[1], UiValue::from(vec![1.into(), 2.into()])));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&paths)
                    .with(|o| o.capture_properties = capture),
            )
            .unwrap();
        assert!(store.set(paths[0], true.into()));
        let mut visits = Vec::new();
        mount
            .flush_with_controllers(
                &mut tree,
                &mut store,
                false,
                &|_, _| None,
                |store, candidate, _| {
                    if candidate.tag() == "row" {
                        assert_eq!(candidate.has_active_property("opacity"), capture);
                        let samples = candidate.evaluated_properties(store);
                        assert_eq!(samples.len(), if capture { 2 } else { 0 });
                        for (name, value) in &samples {
                            assert_eq!(candidate.property(store, name).as_ref(), Some(value));
                        }
                        visits.push((
                            candidate.property(store, "opacity"),
                            candidate.property(store, "bg"),
                        ));
                    }
                },
            )
            .unwrap();
        let rows = tree.children(mount.named_node("table").unwrap());
        assert_eq!(rows.len(), 2);
        assert_eq!(visits.len(), 2);
        for (i, (&row, (opacity, bg))) in rows.iter().zip(visits).enumerate() {
            assert_eq!(tree.style(row).unwrap().opacity, [0.5, 1.0][i]);
            assert_eq!(
                mount.active_property(&store, row, "opacity"),
                opacity.as_ref()
            );
            assert_eq!(mount.active_property(&store, row, "bg"), bg.as_ref());
        }
    }
}
