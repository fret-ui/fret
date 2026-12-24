use fret_core::UiTree;
use fret_data::{parse_blueprint, parse_blueprint_with_file_id};

use fret_data::{
    DataStore,
    patch::{MountOptions, mount_blueprint},
};

const APP: &str = r#"@fret(1)
extern readonly title: String = "app.title"
export component Main() { text &label(title) }
"#;

#[test]
fn source_error_preserves_compiler_suggestion() {
    let source = "@fret(1)\nexport component Main() { row(min_w: 24dp) }\n";
    let error = parse_blueprint(source).unwrap_err();
    let diagnostic = &error.diagnostics[0];
    assert_eq!(
        diagnostic.message,
        "E205: unknown built-in property `min_w`"
    );
    let suggestion = "use `w: clamp(min, preferred, max)` instead";
    assert_eq!(diagnostic.suggestion.as_deref(), Some(suggestion));
    assert!(error.to_string().ends_with(&format!("\n  {suggestion}")));
}

#[test]
fn source_warning_preserves_compiler_suggestion() {
    let source = "@fret(1)\nexport component Main() { listbox { text(\"A\"); text(\"B\") } }\n";
    let module = parse_blueprint(source).unwrap().compile(&[]).unwrap();
    let diagnostic = &module.type_graph().warnings()[0];
    assert_eq!(
        diagnostic.message,
        "stacked_frame_control_children: unpositioned children of `listbox` share one frame cell"
    );
    assert_eq!(
        diagnostic.suggestion.as_deref(),
        Some("wrap the children in `row` or `col`, or position them explicitly")
    );
}

#[test]
fn source_mount_projects_host_updates_and_preserves_reload_survivors() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let title = store.path("app.title");
    assert!(store.set(title, "Initial".into()));
    let source = parse_blueprint_with_file_id(APP, 7).unwrap();
    assert!(source.source_snapshot(7).is_some());
    let module = source.compile(&[]).unwrap();
    assert_eq!(
        module.manifest("Main").unwrap().read_paths[0].name,
        "app.title"
    );
    let mut mounted = module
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
    let root = mounted.root();
    let label = mounted.named_node("label").unwrap();
    assert!(mounted.take_delta(&mut store).spawned.contains(&label));
    assert_eq!(
        tree.text_content(label).map(|text| text.as_str()),
        Some("Initial")
    );
    assert!(store.set(title, "Updated".into()));
    store.flush_mounts(&mut tree, [&mut mounted]).unwrap();
    assert!(mounted.bundle_projection_error().is_none());
    assert_eq!(
        tree.text_content(label).map(|text| text.as_str()),
        Some("Updated")
    );
    #[cfg(feature = "hot-reload")]
    {
        use fret_data::patch::patch_blueprint;
        patch_blueprint(
            &mut tree,
            &mut store,
            &mut mounted,
            parse_blueprint(APP).unwrap(),
        )
        .unwrap();
        let replacement =
            parse_blueprint(&APP.replace("text &label(title)", "text &label(\"Other\")")).unwrap();
        patch_blueprint(&mut tree, &mut store, &mut mounted, replacement).unwrap();
        assert_eq!(mounted.root(), root);
        assert_eq!(mounted.named_node("label"), Some(label));
        assert_eq!(
            tree.text_content(label).map(|text| text.as_str()),
            Some("Other")
        );
    }
    mounted.unmount(&mut tree, &mut store);
    assert!(tree.kind(root).is_none());
}

#[test]
fn source_mount_rejects_edits_to_compiled_metadata() {
    let mut source = parse_blueprint(APP).unwrap();
    source.declarations.clear();
    assert!(
        mount_blueprint(
            &mut UiTree::new(),
            &mut DataStore::new(),
            source,
            "Main",
            None
        )
        .is_err()
    );
    assert!(parse_blueprint("@fret(1)\ntemplate Main { text { value: \"old\" } }").is_err());
}
