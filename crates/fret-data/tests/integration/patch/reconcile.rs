use std::fmt::Write as _;

use fret_core::{
    ChangeSource, CommitPolicy, EditMode, EditPhase, InputEvent, NodeKind, PseudoState, UiTree,
    ValueEdit,
    input::{KeyCode, KeyStroke, Modifiers},
    layout::Length,
};
use fret_data::{
    DataStore, PathOrigin, UiValue,
    blueprint::parse_blueprint,
    patch::{mount_blueprint, patch_blueprint},
};
use smol_str::SmolStr;

use super::helpers::track_changes;

#[test]
fn span_only_reload_keeps_clean_presentation_and_updates_provenance() {
    let source = r#"@fret(1)
action save()
export component Main() {
    button &save_button { on click => emit save(); text("Save") }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(&mut tree, &mut store, "Main", track_changes())
        .unwrap();
    let button = tree.children(mount.root())[0];
    let span = mount
        .module()
        .unwrap()
        .documents()
        .declarations("component")
        .next()
        .unwrap()
        .span();
    let mut cursor = tree.subscribe_a11y();
    let _ = cursor.pull(&tree).unwrap();
    tree.clear_dirty();
    mount.take_delta(&mut store);
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mount,
        parse_blueprint(&format!(" {source}")).unwrap(),
    )
    .unwrap();
    assert!(tree.dirty_nodes().is_empty());
    assert!(!cursor.has_pending(&tree));
    assert_eq!(mount.take_delta(&mut store), Default::default());
    assert_eq!(mount.named_node("save_button"), Some(button));
    let next = mount
        .module()
        .unwrap()
        .documents()
        .declarations("component")
        .next()
        .unwrap()
        .span();
    assert_eq!(next.start, span.start + 1);
}

#[test]
fn hot_reload_of_500_nodes_keeps_focus_and_state() {
    let document = |width, reloaded| {
        let mut source = format!(
            "@fret(1)\nextern tab: String\nextern readonly score: Int\nexport component Main() {{\n col &root(w: {width}px) {{\n"
        );
        if reloaded {
            source.push_str("text &inserted(f\"{score}\")\n");
        }
        for index in 0..500 {
            let index = if reloaded { 499 - index } else { index };
            writeln!(source, "text_input &row{index}(value <=> tab using .enter)").unwrap();
        }
        source.push_str(" }\n}\n");
        source
    };
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let tab = store.path("tab");
    assert!(store.set(tab, "initial".into()));
    let score = store.key::<i32>("score");
    let _ = store.set_typed(score, 72);
    let mut mounted = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(&document(240, false)).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let panel = tree.children(mounted.root())[0];
    let children = tree.children(panel).to_vec();
    let focused = children[250];
    tree.set_focus(Some(focused));
    tree.set_pseudo_state(focused, PseudoState::HOVERED | PseudoState::ACTIVE, true);
    let edit = |trigger| {
        ValueEdit::new(
            EditMode::Absolute(UiValue::Str("saved".into())),
            EditPhase::Commit,
            trigger,
            ChangeSource::Keyboard,
        )
    };
    assert!(!tree.edit_bound_value(focused, "value", edit(CommitPolicy::Change)));
    assert!(tree.set_text_selection_utf16(focused, [0, 7]));
    let _ = tree.dispatch(
        mounted.root(),
        InputEvent::TextCommit("saved".into()),
        Default::default(),
    );
    let _ = tree.dispatch(
        mounted.root(),
        InputEvent::KeyDown {
            stroke: KeyStroke {
                physical_key: None,
                key: KeyCode::Enter,
                modifiers: Modifiers::default(),
            },
            repeat: false,
        },
        Default::default(),
    );
    let published = store.publish_frame(&mut tree, []).unwrap();
    assert!(published.into_actions().any(|action| matches!(action,
        fret_core::UiAction::SetPath { path, phase: EditPhase::Commit, .. } if path == tab
    )));
    assert!(store.set(tab, "saved".into()));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.kind(focused), Some(&NodeKind::Text("saved".into())));
    tree.set_text_editing(focused, true);
    assert!(tree.set_text_selection_utf16(focused, [0, 5]));
    let _ = tree.dispatch(
        mounted.root(),
        InputEvent::TextCommit("draft".into()),
        Default::default(),
    );
    let steps = if cfg!(debug_assertions) { 1 } else { 20 };
    for step in 0..steps {
        let width = 300 + step % 2;
        let source = document(width, true);
        patch_blueprint(
            &mut tree,
            &mut store,
            &mut mounted,
            parse_blueprint(&source).unwrap(),
        )
        .unwrap();
        assert_eq!(
            tree.style(panel).unwrap().w,
            Some(fret_core::layout::AxisSizing::Length(Length::Px(
                width as f32
            )))
        );
    }
    let reordered = tree.children(panel).to_vec();
    assert!(reordered[1..].iter().eq(children.iter().rev()));
    assert_eq!(tree.text_content(reordered[0]).unwrap().as_str(), "72");
    assert_eq!(tree.focused(), Some(focused));
    assert!(
        tree.pseudo_state(focused)
            .contains(PseudoState::HOVERED | PseudoState::ACTIVE | PseudoState::FOCUSED)
    );
    assert_eq!(tree.kind(focused), Some(&NodeKind::Text("draft".into())));
    assert_eq!(store.get(tab), Some(&UiValue::Str("saved".into())));
    assert_eq!(store.origin(tab), Some(PathOrigin::Host));
    assert_eq!(store.get_typed(score), Some(72));
    assert_eq!(store.origin(score.id()), Some(PathOrigin::Host));
    let span = mounted.source_span(focused).unwrap();
    assert_eq!(span.file_id, 0);
    assert!(
        document(300, true)[span.start..span.start + span.len].starts_with("text_input &row250")
    );
    let error = parse_blueprint("@fret(1)\nskin Invalid { bg: #wrong }").unwrap_err();
    assert!(error.span.start > 0 && error.span.len > 0);
    let invalid_reload = r#"@fret(1)
extern readonly tab: Int
state discarded: String = "duplicate"
export component Main() { text(f"{tab}") }
"#;
    let error = patch_blueprint(
        &mut tree,
        &mut store,
        &mut mounted,
        parse_blueprint(invalid_reload).unwrap(),
    )
    .unwrap_err();
    assert!(
        error
            .message
            .contains("extern conflicts with the host value")
    );
    assert!(
        store
            .find_path(&mounted.namespace().unwrap().qualify("discarded"))
            .is_none()
    );
    assert_eq!(tree.children(panel), &reordered);
    assert_eq!(tree.focused(), Some(focused));
    let latest = UiValue::Str("latest".into());
    let _ = store.set(tab, latest.clone());
    mounted.flush(&mut tree, &mut store).unwrap();
    assert!(
        store
            .find_path(&mounted.namespace().unwrap().qualify("current"))
            .is_none()
    );
    assert_eq!(
        tree.kind(children[0]),
        Some(&NodeKind::Text("latest".into()))
    );
    assert_eq!(tree.kind(focused), Some(&NodeKind::Text("draft".into())));
    tree.set_text_editing(focused, false);
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.kind(focused), Some(&NodeKind::Text("latest".into())));
}

#[test]
fn recovering_focus_skips_every_positional_field_reused_by_a_patch() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    for name in ["width", "height", "opacity"] {
        let key = store.key::<SmolStr>(name);
        let _ = store.set_typed(key, name.into());
    }
    let source = r#"@fret(1)
extern width: String
extern height: String
extern opacity: String
export component Main() {
    text_input(value <=> width)
    text_input(value <=> height)
}
"#;
    let mut mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let root = mount.root();
    let width = tree.children(root)[0];
    tree.set_focus(Some(width));
    let _ = tree.dispatch(
        root,
        InputEvent::ImePreedit {
            text: "输入".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    let revised = source.replace(
        "export component Main() {",
        "export component Main() { text_input(value <=> opacity);",
    );
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mount,
        parse_blueprint(&revised).unwrap(),
    )
    .unwrap();
    assert_eq!(tree.children(root)[0], width);
    assert_eq!(tree.focused(), None);
    let _ = tree.dispatch(
        root,
        InputEvent::TextCommit("输入".into()),
        Default::default(),
    );
    assert!(
        store
            .publish_frame(&mut tree, [])
            .unwrap()
            .actions()
            .is_empty()
    );
    assert_eq!(tree.kind(width), Some(&NodeKind::Text("opacity".into())));
}

#[test]
fn explicit_editor_ids_survive_parent_and_control_flow_restructuring() {
    let field = r#"text_input &title(value: "original")"#;
    for (declaration, before, after) in [
        (
            "",
            format!("frame {{ {field} }}"),
            format!("col {{ frame {{ {field} }} }}"),
        ),
        (
            "",
            format!("if show {{ {field} }}"),
            format!(
                r#"if !show {{ text_input &alternative(value: "alternate") }}; if show {{ {field} }}"#
            ),
        ),
        (
            r#"component Field() { text_input &title(value: "original") }"#,
            "Field &existing;".into(),
            "Field &added; Field &existing;".into(),
        ),
    ] {
        let document = |body: &str| {
            parse_blueprint(&format!(
                "@fret(1)\nextern readonly show: Bool\n{declaration}\nexport component Main() {{\n{body}\n}}"
            ))
            .unwrap()
        };
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let show = store.key::<bool>("show");
        let _ = store.set_typed(show, true);
        let mut mount = document(&before)
            .compile(&[])
            .unwrap()
            .mount(&mut tree, &mut store, "Main", track_changes())
            .unwrap();
        let root = mount.root();
        let branch = tree.children(root)[0];
        let input = tree.children(branch).first().copied().unwrap_or(branch);
        mount.take_delta(&mut store);
        tree.set_focus(Some(input));
        let other_seat = fret_core::SeatId(1);
        assert!(tree.set_focus_for_seat(root, other_seat, input));
        let _ = tree.dispatch(
            root,
            InputEvent::ImePreedit {
                text: "入力".into(),
                selection_utf16: None,
            },
            Default::default(),
        );
        assert!(tree.marked_range_utf16(input).is_some());
        patch_blueprint(&mut tree, &mut store, &mut mount, document(&after)).unwrap();
        assert!(
            !mount.take_delta(&mut store).sessions_reset.contains(&input),
            "{after}"
        );
        assert_eq!(tree.focused_for_seat(other_seat), Some(input), "{after}");
        assert!(
            tree.pseudo_state(input).contains(PseudoState::FOCUSED),
            "{after}"
        );
        assert!(tree.marked_range_utf16(input).is_some(), "{after}");
        assert_eq!(
            tree.kind(input),
            Some(&NodeKind::Text("original入力".into())),
            "{after}"
        );
    }
}

#[test]
fn unchanged_anonymous_leaf_preserves_focus_while_other_bindings_flush() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let value = store.key::<SmolStr>("value");
    let _ = store.set_typed(value, "before".into());
    let source = || {
        parse_blueprint(
            r#"@fret(1)
extern value: String
export component Main() { text_input(value: ""); text_input &destination(value <=> value) }"#,
        )
        .unwrap()
    };
    let mut mount = mount_blueprint(&mut tree, &mut store, source(), "Main", None).unwrap();
    let [old, next]: [_; 2] = tree.children(mount.root()).try_into().unwrap();
    tree.set_focus(Some(old));
    let _ = store.set_typed(value, "after".into());
    patch_blueprint(&mut tree, &mut store, &mut mount, source()).unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.focused(), Some(old));
    assert_eq!(tree.text_edit(next).unwrap().draft(), "after");
}
