#[cfg(feature = "hot-reload")]
#[test]
fn deep_blocks_compile_expand_and_revalidate_live_parts_on_a_debug_stack() {
    use fret_core::{UiTree, layout::DisplayMode};
    use fret_data::{DataStore, parse_blueprint, patch::patch_blueprint};

    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let mut source = String::from(
                "@fret(1)\nextern readonly selected: Bool = \"selected\"\n\
                 export component Main() { col &control { col &track as part track {\n",
            );
            // Exercise nested node and branch records within the ROM expansion limit.
            let mut closing = String::new();
            for depth in 0..29 {
                source.push_str("col {\n");
                closing.push_str("}\n");
                if depth % 8 == 0 {
                    source.push_str("if true {\n");
                    closing.push_str("}\n");
                }
            }
            source.push_str(
                "if selected { text &thumb(\"before\") as part thumb }\n\
                 else { text &grip(\"before\") as part grip }\n",
            );
            source.push_str(&closing);
            source.push_str("} } }");
            let program = parse_blueprint(&source).unwrap().compile(&[]).unwrap();
            let mut tree = UiTree::new();
            let mut store = DataStore::new();
            let selected = store.path("selected");
            assert!(store.set(selected, false.into()));
            let mut mount = program
                .mount(&mut tree, &mut store, "Main", Default::default())
                .unwrap();
            let track = mount.named_node("track").unwrap();
            assert!(mount.named_node("thumb").is_none());
            let grip = mount.named_node("grip").unwrap();
            assert_eq!(mount.part(track), Some("track"));
            assert_eq!(mount.part(grip), Some("grip"));
            assert_eq!(tree.style(grip).unwrap().display_mode, DisplayMode::Auto);
            assert!(store.set(selected, true.into()));
            mount.flush(&mut tree, &mut store).unwrap();
            let thumb = mount.named_node("thumb").unwrap();
            assert_eq!(tree.style(thumb).unwrap().display_mode, DisplayMode::Auto);
            assert!(tree.kind(grip).is_none());
            let edited = source.replace("before", "after");
            patch_blueprint(
                &mut tree,
                &mut store,
                &mut mount,
                parse_blueprint(&edited).unwrap(),
            )
            .unwrap();
            assert_eq!(mount.named_node("thumb"), Some(thumb));
            assert_eq!(mount.part(thumb), Some("thumb"));
            assert_eq!(tree.text_content(thumb).unwrap().as_str(), "after");
            assert_eq!(tree.style(thumb).unwrap().display_mode, DisplayMode::Auto);
            assert!(mount.named_node("grip").is_none());
        })
        .unwrap()
        .join()
        .unwrap();
}
