use fret_core::{UiTree, layout::Length};
use fret_data::{
    DataStore, UiValue, ValueKind,
    blueprint::{parse_blueprint, parse_blueprint_with_tags},
    patch::{
        CustomPropSpec, CustomTagSpec, MountDelta, mount_blueprint_with_tags, patch_blueprint,
    },
};
use fret_render::Color;

use super::helpers::track_changes;

#[test]
fn custom_tag_contract_rejects_invalid_mounts_and_patches_atomically() {
    let tags = [CustomTagSpec::new(
        "gauge",
        &[
            CustomPropSpec {
                name: "level",
                kind: ValueKind::I64,
                required: true,
            },
            CustomPropSpec {
                name: "unit",
                kind: ValueKind::Str,
                required: false,
            },
        ],
    )];
    let missing = r#"@fret(1)
export component Main() { gauge(unit: "kg") }"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let error = mount_blueprint_with_tags(
        &mut tree,
        &mut store,
        fret_data::blueprint::parse_blueprint_with_tags(missing, &tags).unwrap(),
        "Main",
        None,
        &tags,
    )
    .unwrap_err();
    assert_eq!(error.span.start, missing.find("gauge").unwrap());
    assert!(error.message.contains("requires `level`"));
    assert!(tree.is_empty());
    let valid = r#"@fret(1)
state level: Int = 3
export component Main() {
    out current: Int = level
    gauge &stable(level: level, unit: "kg")
}"#;
    let mut mounted = parse_blueprint_with_tags(valid, &tags)
        .unwrap()
        .compile(&tags)
        .unwrap()
        .mount(&mut tree, &mut store, "Main", track_changes())
        .unwrap();
    let id = tree.children(mounted.root())[0];
    assert_eq!(mounted.named_output("current"), Some(&UiValue::I64(3)));
    assert_eq!(mounted.take_delta(&mut store).spawned, [id]);
    let invalid = r#"@fret(1)
state discarded: Int = 1
export component Main() {
    out current: Int = discarded
    gauge &stable(level: false, unit: "kg")
}"#;
    let error = patch_blueprint(
        &mut tree,
        &mut store,
        &mut mounted,
        fret_data::blueprint::parse_blueprint_with_tags(invalid, &tags).unwrap(),
    )
    .unwrap_err();
    assert!(
        error
            .message
            .contains("`gauge` property `level` has an incompatible type")
    );
    assert!(
        invalid[error.span.start..error.span.start + error.span.len].starts_with("gauge &stable")
    );
    assert_eq!(mounted.named_output("current"), Some(&UiValue::I64(3)));
    assert_eq!(tree.children(mounted.root()), &[id]);
    assert_eq!(
        mounted.active_prop(&store, id, "level"),
        Some(UiValue::I64(3))
    );
    assert_eq!(mounted.take_delta(&mut store), MountDelta::default());
}

#[test]
fn custom_tag_render_property_names_keep_the_types_declared_by_the_tag() {
    let tags = [CustomTagSpec::new(
        "gauge",
        &[
            CustomPropSpec {
                name: "fit",
                kind: ValueKind::Str,
                required: true,
            },
            CustomPropSpec {
                name: "view-box",
                kind: ValueKind::I64,
                required: true,
            },
        ],
    )];
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mounted = mount_blueprint_with_tags(
        &mut tree,
        &mut store,
        fret_data::blueprint::parse_blueprint_with_tags(
            r#"@fret(1)
export component Main() { gauge(fit: "width", view_box: 4) }
"#,
            &tags,
        )
        .unwrap(),
        "Main",
        None,
        &tags,
    )
    .unwrap();
    let id = tree.children(mounted.root())[0];
    assert_eq!(mounted.active_prop(&store, id, "fit"), Some("width".into()));
    assert_eq!(mounted.active_prop(&store, id, "view-box"), Some(4.into()));
}

#[test]
fn custom_props_survive_edge_names_aliases_and_typed_reload() {
    let tags = [CustomTagSpec::new(
        "gauge",
        &[
            CustomPropSpec {
                name: "bg",
                kind: ValueKind::Color,
                required: true,
            },
            CustomPropSpec {
                name: "fill",
                kind: ValueKind::Color,
                required: true,
            },
            CustomPropSpec {
                name: "padding_extra",
                kind: ValueKind::Length,
                required: true,
            },
            CustomPropSpec {
                name: "inset_offset",
                kind: ValueKind::Length,
                required: true,
            },
            CustomPropSpec {
                name: "inset_area",
                kind: ValueKind::Str,
                required: false,
            },
            CustomPropSpec {
                name: "margin_label",
                kind: ValueKind::Str,
                required: true,
            },
        ],
    )];
    let source = r##"@fret(1)
extern readonly hint: String
export component Main() {
    gauge &stable(bg: #224466, fill: #336699, padding_extra: 50px, inset_offset: 12px,
        inset_area: "25%", margin_label: "safe-start", inset_hint: hint, pad: 4px, pad_top: 9px)
}
"##;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let hint = store.path("hint");
    let _ = store.set(hint, UiValue::Str("first".into()));
    let mut mounted = parse_blueprint_with_tags(source, &tags)
        .unwrap()
        .compile(&tags)
        .unwrap()
        .mount(&mut tree, &mut store, "Main", track_changes())
        .unwrap();
    let id = tree.children(mounted.root())[0];
    let background = Some(UiValue::Color(Color::from_srgb8(0x22, 0x44, 0x66, 0xff)));
    for name in ["bg", "background"] {
        assert_eq!(mounted.active_prop(&store, id, name), background);
    }
    for (name, kind) in [
        (
            "fill",
            UiValue::Color(Color::from_srgb8(0x33, 0x66, 0x99, 0xff)),
        ),
        ("padding_extra", UiValue::Length(Length::Px(50.0))),
        ("inset_offset", UiValue::Length(Length::Px(12.0))),
        ("inset_area", UiValue::Str("25%".into())),
        ("margin_label", UiValue::Str("safe-start".into())),
    ] {
        assert_eq!(mounted.active_prop(&store, id, name), Some(kind), "{name}");
    }
    let padding = tree.style(id).unwrap().padding;
    assert_eq!(padding.start, Length::Px(4.0));
    assert_eq!(padding.top, Length::Px(9.0));
    assert_eq!(mounted.take_delta(&mut store).spawned, [id]);

    let _ = store.set(hint, UiValue::Str("updated".into()));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        mounted.active_prop(&store, id, "inset_hint"),
        Some(UiValue::Str("updated".into()))
    );
    assert_eq!(mounted.take_delta(&mut store).props_changed, [id]);

    let valid = source.replace("padding_extra: 50px", "padding_extra: 75px");
    let valid = valid.replace(r##"fill: #336699"##, "fill: #33669980");
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mounted,
        fret_data::blueprint::parse_blueprint_with_tags(&valid, &tags).unwrap(),
    )
    .unwrap();
    assert_eq!(tree.children(mounted.root()), &[id]);
    let length = Some(UiValue::Length(Length::Px(75.0)));
    assert_eq!(mounted.active_prop(&store, id, "padding_extra"), length);
    assert_eq!(
        mounted.active_prop(&store, id, "fill"),
        Some(UiValue::Color(Color::from_srgb8(0x33, 0x66, 0x99, 0x80)))
    );
    assert_eq!(mounted.take_delta(&mut store).props_changed, [id]);

    let invalid = valid.replace("padding_extra: 75px", "padding_extra: true");
    let error = patch_blueprint(
        &mut tree,
        &mut store,
        &mut mounted,
        fret_data::blueprint::parse_blueprint_with_tags(&invalid, &tags).unwrap(),
    )
    .unwrap_err();
    assert!(
        error
            .message
            .contains("`gauge` property `padding_extra` has an incompatible type")
    );
    assert!(
        invalid[error.span.start..error.span.start + error.span.len].starts_with("gauge &stable")
    );
    assert_eq!(mounted.active_prop(&store, id, "padding_extra"), length);
    assert_eq!(mounted.take_delta(&mut store), MountDelta::default());
}

#[test]
fn retagging_a_custom_controller_clears_its_retired_projection() {
    use fret_core::{
        FocusMode,
        semantics::{SemanticsNode, SemanticsRole},
    };

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = parse_blueprint_with_tags(
        "@fret(1)\nexport component Main() { catalog &items }",
        &[CustomTagSpec::new("catalog", &[])],
    )
    .unwrap()
    .compile(&[CustomTagSpec::new("catalog", &[])])
    .unwrap()
    .mount(&mut tree, &mut store, "Main", track_changes())
    .unwrap();
    let root = mount.root();
    let node = tree.children(root)[0];
    let occupant = tree.occupant_id(node).unwrap();
    let mut semantics = SemanticsNode::new(SemanticsRole::ListBox);
    semantics.size_of_set = Some(12);
    tree.node_mut(node)
        .unwrap()
        .set_semantics(Some(semantics))
        .unwrap();
    tree.set_control_focus_mode(node, Some(FocusMode::All));
    assert!(tree.set_focus_in(root, node));

    let replacement = "@fret(1)\nexport component Main() { frame &items(a11y_label: \"Catalog\") }";
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mount,
        parse_blueprint(replacement).unwrap(),
    )
    .unwrap();

    let [replacement]: [_; 1] = tree.children(root).try_into().unwrap();
    assert!(!occupant.is_live_in(&tree));
    assert_eq!(tree.focused(), None);
    assert_eq!(tree.focus_mode(replacement), FocusMode::None);
    let semantics = tree.semantic_node(replacement).unwrap();
    assert_eq!(semantics.role, SemanticsRole::Box);
    assert_eq!(semantics.size_of_set, None);
    assert_eq!(semantics.label.as_deref(), Some("Catalog"));
}
