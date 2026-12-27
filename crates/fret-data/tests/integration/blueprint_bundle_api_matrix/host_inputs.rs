use super::*;
use fret_data::{
    PathPrivacy,
    runtime::{BundleMountOptions, FretBundle},
};

#[test]
fn resumed_subtree_publishes_the_latest_samples_once() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut view = mount(
        &mut tree,
        &mut store,
        r#"@fret(1)
state label: String = "initial"
export component Main() { col &panel { text &label(label) } }
"#,
        &[],
    );
    let panel = view.named_node("panel").unwrap();
    let label = view.named_node("label").unwrap();
    let path = view.state_path(None, "label").unwrap();
    assert!(view.set_subtree_bindings(&mut store, panel, SubtreeBindings::Suspend));
    assert!(store.set(path, "current".into()));
    view.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_content(label).unwrap().as_str(), "initial");
    assert!(view.set_subtree_bindings(&mut store, panel, SubtreeBindings::FollowVisibility));
    assert!(view.publish_resumed_bindings(&mut tree, &mut store));
    assert!(view.bundle_projection_error().is_none());
    assert_eq!(tree.text_content(label).unwrap().as_str(), "current");
    assert!(!view.publish_resumed_bindings(&mut tree, &mut store));
}

#[test]
fn direct_bundle_controller_inputs_include_only_requested_live_properties() {
    let source = r#"@fret(1)
extern flag: Bool
export component Main() {
    toggle &toggle(value <=> flag) { row &trigger(opacity: 0.4) @wire(headless::Toggle::Trigger) as export part trigger }
}
"#;
    let module = parse_blueprint_with_tags(source, &[TOGGLE])
        .unwrap()
        .compile(&[TOGGLE])
        .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let flag = store.path("flag");
    assert!(store.set(flag, true.into()));
    let bundle =
        FretBundle::from_fretb(module.fretb_bytes().unwrap(), &Default::default()).unwrap();
    let direct = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[flag])
                .with_tags(&[TOGGLE]),
        )
        .unwrap();
    let toggle = direct.named_node("toggle").unwrap();
    let trigger = direct.named_node("trigger").unwrap();
    MountedBlueprint::with_bundle_control_inputs(
        &tree,
        &store,
        &direct,
        toggle,
        [trigger],
        &["value", "opacity"],
        |inputs| {
            assert_eq!(inputs.root(), toggle);
            assert!(inputs.is_live_node(toggle) && inputs.is_live_node(trigger));
            assert!(!inputs.is_live_node(direct.root()));
            assert_eq!(inputs.write_binding(toggle, "value").unwrap().path, flag);
            assert_eq!(
                inputs.active_prop(&store, toggle, "value"),
                Some(true.into())
            );
            assert_eq!(
                inputs.active_prop(&store, trigger, "opacity"),
                Some(0.4.into())
            );
            assert_eq!(inputs.active_prop(&store, trigger, "value"), None);
        },
    );
}

#[test]
fn bundle_submit_grants_follow_the_retained_editor_and_route() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("draft");
    assert!(store.set(path, "test credential".into()));
    assert!(store.set_privacy(path, PathPrivacy::Secret));
    let mut view = mount(
        &mut tree,
        &mut store,
        r#"@fret(1)
extern secret draft: String
action save()
export component Main() { col &form {
    text_input &editor(value <=> draft, w: 120px, h: 26px)
    button &submit { on click => emit save() }
} }
"#,
        &[],
    );
    let [form, editor, submit] =
        ["form", "editor", "submit"].map(|name| view.named_node(name).unwrap());
    assert_eq!(
        view.owned_subtree(&tree, form).collect::<Vec<_>>(),
        [form, editor, submit]
    );
    assert!(view.owns_live_node(&tree, editor));
    let attribute = view
        .authorize_secret_field_attr(&tree, &store, (editor, path), submit, "data-filled")
        .unwrap();
    let allowed = |tree: &UiTree, store: &DataStore| {
        store.allows_derived_field_attr(
            tree,
            (editor, Some(path)),
            submit,
            "data-filled",
            Some(&attribute),
        )
    };
    assert!(allowed(&tree, &store));
    assert!(!store.allows_derived_field_attr(
        &tree,
        (editor, Some(path)),
        submit,
        "data-valid",
        Some(&attribute)
    ));
    let inferred = view
        .grant_submit(&tree, &mut store, submit, EventKind::Click, path, "save")
        .unwrap();
    let explicit = view
        .grant_editor_submit(
            &tree,
            &mut store,
            (submit, EventKind::Click),
            (editor, path),
            "save",
        )
        .unwrap();
    assert_eq!(inferred.editor_provenance(), explicit.editor_provenance());
    assert_eq!(explicit.editor_provenance().unwrap().editor.node, editor);
    view.unmount(&mut tree, &mut store);
    assert!(!allowed(&tree, &store));
}
