#[cfg(feature = "hot-reload")]
#[test]
fn deep_blocks_mount_reload_and_rollback_on_a_one_mib_stack() {
    use fret_core::{UiTree, layout::DisplayMode};
    use fret_data::{
        DataStore, parse_blueprint,
        patch::{MountOptions, patch_blueprint},
    };

    std::thread::Builder::new()
        .stack_size(1024 * 1024)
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
            let rows = store.path("stack_rows");
            assert!(store.set(rows, vec![1_i64.into(), 2_i64.into()].into()));
            let mut mount = program
                .mount(
                    &mut tree,
                    &mut store,
                    "Main",
                    MountOptions {
                        track_changes: true,
                        ..Default::default()
                    },
                )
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
            let edited = source
                .replace("before", "after")
                .replace("if selected {", "if selected { text(\"extra\");");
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

            let rejected = edited
                .replace(
                    "extern readonly selected",
                    "extern readonly stack_rows: List<Int>\nextern readonly selected",
                )
                .replace(
                    "text(\"extra\");",
                    "for group in [0] key group {\n\
                        for item in stack_rows key item @bounded(max: 1) { text(f\"{item}\") }\n\
                     }",
                );
            let nodes = tree.len();
            let error = patch_blueprint(
                &mut tree,
                &mut store,
                &mut mount,
                parse_blueprint(&rejected).unwrap(),
            )
            .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("loop exceeds its @bounded maximum"),
                "{error}"
            );
            assert_eq!(tree.len(), nodes);
            assert_eq!(mount.named_node("thumb"), Some(thumb));
            assert_eq!(tree.text_content(thumb).unwrap().as_str(), "after");
            assert!(mount.take_delta(&mut store).spawned.contains(&thumb));
            assert!(
                mount
                    .unmount(&mut tree, &mut store)
                    .removed
                    .contains(&thumb)
            );
            assert!(tree.kind(thumb).is_none());
        })
        .unwrap()
        .join()
        .unwrap();
}

#[cfg(feature = "hot-reload")]
#[test]
fn max_depth_compile_mount_reload_rollback_drop_on_one_mib() {
    use fret_core::UiTree;
    use fret_data::{
        DataStore, parse_blueprint,
        patch::{MountOptions, patch_blueprint},
    };

    fn run() {
        const DEPTH: usize = 60;
        let source = |text: &str| {
            format!(
                "@fret(1)\nexport component Main() {{ {} text &leaf(\"{text}\", key: \"leaf\")\n{} }}",
                "col {\n".repeat(DEPTH),
                "}\n".repeat(DEPTH),
            )
        };
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let program = parse_blueprint(&source("old"))
            .unwrap()
            .compile(&[])
            .unwrap();
        let mut mount = program
            .mount(
                &mut tree,
                &mut store,
                "Main",
                MountOptions {
                    track_changes: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let leaf = mount.named_node("leaf").unwrap();
        patch_blueprint(
            &mut tree,
            &mut store,
            &mut mount,
            parse_blueprint(&source("new")).unwrap(),
        )
        .unwrap();
        assert_eq!(mount.named_node("leaf"), Some(leaf));
        assert_eq!(tree.text_content(leaf).unwrap().as_str(), "new");

        let rows = store.path("rows");
        assert!(store.set(rows, vec![1_i64.into(), 2_i64.into()].into()));
        let rejected = source("rejected")
            .replacen("@fret(1)", "@fret(1)\nextern readonly rows: List<Int>", 1)
            .replacen(
                "col {\n",
                "col {\nfor group in [0] key group {\n\
                    for item in rows key item @bounded(max: 1) { text(f\"{item}\") }\n}\n",
                1,
            );
        let count = tree.len();
        let error = patch_blueprint(
            &mut tree,
            &mut store,
            &mut mount,
            parse_blueprint(&rejected).unwrap(),
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("loop exceeds its @bounded maximum"),
            "{error}"
        );
        assert_eq!(tree.len(), count);
        assert_eq!(mount.named_node("leaf"), Some(leaf));
        assert_eq!(tree.text_content(leaf).unwrap().as_str(), "new");
        assert!(mount.take_delta(&mut store).spawned.contains(&leaf));
        assert!(mount.unmount(&mut tree, &mut store).removed.contains(&leaf));
        drop((mount, program, tree, store));
    }

    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}
