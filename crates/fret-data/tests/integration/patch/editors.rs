use fret_core::{
    ChangeSource, CommitPolicy, EditMode, EditPhase, InputEvent, NodeKind, UiTree,
    input::{KeyCode, KeyStroke, Modifiers},
};
use fret_data::{
    DataStore, UiValue,
    blueprint::parse_blueprint,
    patch::{mount_blueprint, patch_blueprint},
};
use fret_render::Color;
use smol_str::SmolStr;

use super::helpers::track_changes;

#[test]
fn edited_text_restores_literal_and_constant_expression_values_after_reload() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let source = |value: &str| {
        parse_blueprint(&format!(
            "@fret(1)\nexport component Main() {{ text_input &field(value: {value}) }}"
        ))
        .unwrap()
    };
    let mut mount =
        mount_blueprint(&mut tree, &mut store, source(r#""initial""#), "Main", None).unwrap();
    let id = tree.children(mount.root())[0];
    for (previous, input, expected) in [
        ("initial", r#"f"{2 + 2}""#, "4"),
        ("4", r#""final""#, "final"),
    ] {
        assert!(tree.set_focus_in(mount.root(), id));
        tree.set_text_editing(id, true);
        assert!(tree.is_text_editing(id));
        assert!(tree.set_text_selection_utf16(id, [0, previous.len()]));
        assert!(
            tree.dispatch(
                mount.root(),
                InputEvent::TextCommit("draft".into()),
                Default::default()
            )
            .consumed
        );
        assert_eq!(tree.kind(id), Some(&NodeKind::Text("draft".into())));
        patch_blueprint(&mut tree, &mut store, &mut mount, source(input)).unwrap();
        assert_eq!(tree.kind(id), Some(&NodeKind::Text("draft".into())));
        tree.set_text_editing(id, false);
        let stats = mount.flush_with_stats(&mut tree, &mut store).unwrap();
        assert_eq!(stats.bindings_evaluated, 0);
        assert_eq!(tree.kind(id), Some(&NodeKind::Text(expected.into())));
    }
}

#[test]
fn mounted_text_input_defers_reads_for_blur_and_enter_and_applies_each_commit_policy() {
    use fret_core::UiAction;

    for (name, after_edit, after_blur, after_enter) in [
        ("change", true, false, false),
        ("blur", false, true, false),
        ("enter", false, false, true),
    ] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let path = store.path("label");
        let _ = store.set(path, UiValue::Str("初".into()));
        let source = format!(
            r#"@fret(1)
extern label: String
export component Main() {{ text_input(value <=> label using .{name}); button {{ text("OK") }} }}"#
        );
        let mut mounted = mount_blueprint(
            &mut tree,
            &mut store,
            parse_blueprint(&source).unwrap(),
            "Main",
            None,
        )
        .unwrap();
        let root = mounted.root();
        let input = tree.children(root)[0];
        let next = tree.children(root)[1];
        tree.set_focus(Some(input));
        assert!(tree.wants_keyboard(root));
        let _ = tree.dispatch(
            root,
            InputEvent::ImePreedit {
                text: "中文".into(),
                selection_utf16: Some(fret_core::Utf16Range::new(1, 2)),
            },
            Default::default(),
        );
        if name != "change" {
            let _ = store.set(path, UiValue::Str("外部".into()));
        }
        mounted.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.text_edit(input).unwrap().draft(), "初中文");
        assert!(
            store
                .publish_frame(&mut tree, [])
                .unwrap()
                .actions()
                .is_empty()
        );
        let _ = tree.dispatch(
            root,
            InputEvent::TextCommit("中".into()),
            Default::default(),
        );
        let edit = |store: &mut DataStore, tree: &mut UiTree, expected| {
            let actions = store
                .publish_frame(tree, [])
                .unwrap()
                .into_actions()
                .collect::<Vec<_>>();
            if expected {
                assert!(
                    matches!(actions.as_slice(), [UiAction::SetPath { source, path: target,
                    mode: EditMode::Absolute(value), phase: EditPhase::Commit, source_kind: ChangeSource::Keyboard,
                    surface, channel: None, .. }] if *source == input && *target == path && *surface == tree.surface_origin(root) && value.as_str() == Some("初中"))
                );
                let _ = store.set(path, UiValue::Str("初中".into()));
            } else {
                assert!(actions.is_empty());
            }
        };
        edit(&mut store, &mut tree, after_edit);
        let confirm = InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Enter, Modifiers::default()),
            repeat: false,
        };
        assert!(tree.dispatch(root, confirm, Default::default()).ime_owned);
        assert!(
            store
                .publish_frame(&mut tree, [])
                .unwrap()
                .actions()
                .is_empty()
        );
        let _ = tree.dispatch(
            root,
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
        edit(&mut store, &mut tree, after_enter);
        let moved = tree.dispatch(
            root,
            InputEvent::KeyDown {
                stroke: KeyStroke {
                    physical_key: None,
                    key: KeyCode::Tab,
                    modifiers: Modifiers::default(),
                },
                repeat: false,
            },
            Default::default(),
        );
        assert_eq!(moved.target, Some(next));
        edit(&mut store, &mut tree, after_blur);
        assert!(!tree.is_text_editing(input));
        mounted.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.kind(input), Some(&NodeKind::Text("初中".into())));
    }
}

#[test]
fn declarative_text_editors_apply_multiline_and_primary_enter_submit() {
    use fret_core::UiAction;

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let path = store.key::<SmolStr>("note");
    let _ = store.set_typed(path, "draft".into());
    let source = r#"@fret(1)
extern note: String
export component Main() {
    text_input(multiline: true, value: "notes", a11y_label: "Notes")
    text_input(multiline: true, value: "alias")
    text_input(multiline: true, value: "message")
    text_input(value: "line")
    text_input(value: "override", multiline: false)
    text_input(value <=> note using .enter, multiline: true, primary_enter_submit: true)
}
"#;
    let mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let root = mount.root();
    let fields = tree.children(root).to_vec();
    let enter = |tree: &mut UiTree, modifiers| {
        let _ = tree.dispatch(
            root,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Enter, modifiers),
                repeat: false,
            },
            Default::default(),
        );
    };
    for (&field, expected) in
        fields
            .iter()
            .zip(["notes\n", "alias\n", "message\n", "line", "override"])
    {
        tree.set_focus(Some(field));
        assert!(tree.is_text_editing(field));
        enter(&mut tree, Modifiers::default());
        assert_eq!(tree.kind(field), Some(&NodeKind::Text(expected.into())));
        if expected.ends_with('\n') {
            enter(&mut tree, Modifiers::PRIMARY);
            assert!(tree.is_text_editing(field));
            assert_eq!(tree.kind(field), Some(&NodeKind::Text(expected.into())));
        }
    }

    let field = fields[5];
    tree.set_focus(Some(field));
    enter(&mut tree, Modifiers::default());
    assert_eq!(tree.kind(field), Some(&NodeKind::Text("draft\n".into())));
    assert!(
        store
            .publish_frame(&mut tree, [])
            .unwrap()
            .actions()
            .is_empty()
    );
    enter(&mut tree, Modifiers::PRIMARY);
    assert!(
        matches!(store.publish_frame(&mut tree, []).unwrap().into_actions().collect::<Vec<_>>().as_slice(), [UiAction::SetPath { source, path: target,
        mode: EditMode::Absolute(value), phase: EditPhase::Commit, source_kind: ChangeSource::Keyboard,
        channel: None, .. }] if *source == field && *target == path.id() && value.as_str() == Some("draft\n"))
    );
}

#[test]
fn declarative_text_selection_stays_read_only_across_reload() {
    use fret_core::{
        input::{PointerButton, PointerId, PointerPhase},
        layout::{LayoutPass, ViewportMetrics},
    };

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let value = store.key::<SmolStr>("prose");
    assert!(store.set_typed(value, "Read this".into()));
    let document = |option: &str| {
        parse_blueprint(&format!(
            r"
@fret(1)

extern readonly prose: String
    export component Main() {{ text &prose(prose, w: 100px, h: 24px, {option}) }}
"
        ))
    };
    let mut mount = mount_blueprint(
        &mut tree,
        &mut store,
        document("selectable: true").unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let root = mount.root();
    let prose = tree.children(root)[0];
    let select_all = |tree: &mut UiTree| {
        tree.dispatch(
            root,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Character("a".into()), Modifiers::PRIMARY),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    };
    let select = |tree: &mut UiTree| {
        tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 30.0])));
        let button = PointerButton::Primary;
        for phase in [PointerPhase::Down(button), PointerPhase::Up(button)] {
            let _ = tree.dispatch(
                root,
                phase.at(PointerId::Mouse, [5.0, 5.0]),
                Default::default(),
            );
        }
        assert!(select_all(tree));
        assert_eq!(tree.copy_selection(root), Some("Read this"));
    };
    select(&mut tree);
    assert!(!tree.is_text_editing(prose));
    assert_eq!(tree.cut_selection(root, ChangeSource::Keyboard), None);
    assert!(!tree.paste_text(root, "paste", ChangeSource::Keyboard));
    for event in [
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Backspace, Modifiers::default()),
            repeat: false,
        },
        InputEvent::ImePreedit {
            text: "compose".into(),
            selection_utf16: None,
        },
        InputEvent::TextCommit("type".into()),
    ] {
        assert!(!tree.dispatch(root, event, Default::default()).accepts_text);
    }
    assert_eq!(tree.kind(prose), Some(&NodeKind::Text("Read this".into())));
    assert_eq!(tree.copy_selection(root), Some("Read this"));
    assert!(tree.drain_actions().next().is_none());
    assert_eq!(store.get_typed(value).as_deref(), Some("Read this"));

    let error = document("selectable: 1").unwrap_err();
    assert!(error.message.starts_with("E205:"), "{error}");
    assert_eq!(tree.copy_selection(root), Some("Read this"));

    for option in ["selectable: false", ""] {
        patch_blueprint(&mut tree, &mut store, &mut mount, document(option).unwrap()).unwrap();
        assert_eq!(tree.children(root), &[prose]);
        assert!(!select_all(&mut tree));
        assert_eq!(tree.copy_selection(root), None);
        patch_blueprint(
            &mut tree,
            &mut store,
            &mut mount,
            document("selectable: true").unwrap(),
        )
        .unwrap();
        select(&mut tree);
    }
}

#[test]
fn retagging_a_composing_editor_keeps_its_key_and_discards_only_the_draft() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let old = r#"@fret(1)
export component Main() { text_input &field(value: "起点") }"#;
    let mut mounted = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(old).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let root = mounted.root();
    let field = tree.children(root)[0];
    tree.set_focus(Some(field));
    let _ = tree.dispatch(
        root,
        InputEvent::ImePreedit {
            text: "終点".into(),
            selection_utf16: Some(fret_core::Utf16Range::new(1, 2)),
        },
        Default::default(),
    );
    assert_eq!(
        tree.marked_range_utf16(field),
        Some(fret_core::Utf16Range::new(2, 4))
    );
    let revised = r#"@fret(1)
export component Main() { frame &field }"#;
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mounted,
        parse_blueprint(revised).unwrap(),
    )
    .unwrap();
    let replacement = tree.children(root)[0];
    assert!(tree.text_edit(field).is_none());
    assert_eq!(tree.kind(replacement), Some(&NodeKind::Box));
    assert!(tree.text_edit(replacement).is_none());
    assert!(tree.drain_actions().next().is_none());
}

#[test]
fn reload_only_migrates_compatible_keyed_editor_sessions() {
    use fret_core::{
        PointerId,
        input::PointerPhase,
        layout::{LayoutPass, ViewportMetrics},
    };

    let field = |identity: &str, path: &str, policy: &str, options: &str| {
        format!(
            r#"text_input {identity}(value <=> {path} using .{policy}, w: 100px, h: 30px, overflow_y: .scroll, {options})"#
        )
    };
    let document = |fields: &[String]| {
        parse_blueprint(&format!(
            "@fret(1)\nextern width: String\nextern opacity: String\nexport component Main() {{ {} }}",
            fields.join("\n")
        ))
        .unwrap()
    };
    for (identity, target, policy, options, insert, preserves) in [
        ("", "width", "blur", "", true, false),
        ("&field", "width", "blur", "", true, true),
        ("&field", "opacity", "blur", "", false, false),
        ("&field", "width", "enter", "", false, false),
        (
            "&field",
            "width",
            "blur",
            "multiline: false, primary_enter_submit: false",
            false,
            true,
        ),
        ("&field", "width", "blur", "multiline: true", false, false),
        (
            "&field",
            "width",
            "blur",
            "primary_enter_submit: true",
            false,
            false,
        ),
    ] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let width = store.key::<SmolStr>("width");
        let opacity = store.key::<SmolStr>("opacity");
        let _ = store.set_typed(width, "宽度".into());
        let _ = store.set_typed(opacity, "透明度".into());
        let mut mounted = document(&[field(identity, "width", "blur", "")])
            .compile(&[])
            .unwrap()
            .mount(&mut tree, &mut store, "Main", track_changes())
            .unwrap();
        let _ = mounted.take_delta(&mut store);
        let root = mounted.root();
        let id = tree.children(root)[0];
        let mut measure = |_, _: &NodeKind, _: fret_core::text::ResolvedTextStyle<'_>, _, _| {
            fret_core::layout::Size {
                width: 60.0,
                height: 120.0,
            }
        };
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([120.0, 100.0])).with_measure(&mut measure),
        );
        let bounds = tree.bounds(id).unwrap();
        let _ = tree.dispatch(
            root,
            PointerPhase::Wheel([0.0, 12.0], Default::default())
                .at(PointerId::Mouse, [bounds.x + 1.0, bounds.y + 1.0]),
            Default::default(),
        );
        assert_eq!(tree.scroll_offset(id), [0.0, 12.0]);
        tree.set_focus(Some(id));
        let _ = tree.dispatch(
            root,
            InputEvent::TextCommit("草".into()),
            Default::default(),
        );
        let _ = tree.dispatch(
            root,
            InputEvent::ImePreedit {
                text: "中文".into(),
                selection_utf16: Some(fret_core::Utf16Range::new(1, 2)),
            },
            Default::default(),
        );
        assert_eq!(tree.text_edit(id).unwrap().draft(), "宽度草中文");
        let mut revised = vec![field(identity, target, policy, options)];
        if insert {
            revised.insert(0, field("", "opacity", "blur", ""));
        }
        patch_blueprint(&mut tree, &mut store, &mut mounted, document(&revised)).unwrap();
        assert_eq!(tree.children(root)[usize::from(insert && preserves)], id);
        assert_eq!(
            mounted.take_delta(&mut store).sessions_reset.contains(&id),
            !preserves
        );
        if preserves {
            assert_eq!(tree.focused(), Some(id));
            assert_eq!(tree.text_edit(id).unwrap().draft(), "宽度草中文");
            assert_eq!(
                tree.marked_range_utf16(id),
                Some(fret_core::Utf16Range::new(3, 5))
            );
            assert_eq!(tree.scroll_offset(id), [0.0, 12.0]);
        } else {
            assert_eq!(tree.focused(), None);
            assert!(!tree.is_text_editing(id));
            assert_eq!(tree.marked_range_utf16(id), None);
            assert_eq!(tree.scroll_offset(id), [0.0; 2]);
            let expected = if target == "opacity" || insert {
                "透明度"
            } else {
                "宽度"
            };
            assert_eq!(tree.kind(id), Some(&NodeKind::Text(expected.into())));
        }
        let config = tree.text_edit(id).unwrap().config().unwrap();
        assert_eq!(config.multiline, options == "multiline: true");
        assert_eq!(
            config.submit_on_primary_enter,
            options == "primary_enter_submit: true"
        );
        assert!(tree.drain_actions().next().is_none());
        assert_eq!(store.get_typed(width).unwrap(), "宽度");
        assert_eq!(store.get_typed(opacity).unwrap(), "透明度");
    }
}

#[test]
fn cancelling_a_live_text_session_never_targets_the_replacement_binding() {
    use fret_core::{NodeStyle, UiAction, WriteBinding};

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let [width, opacity] = ["width", "opacity"].map(|name| store.key::<SmolStr>(name));
    let _ = store.set_typed(width, "before".into());
    let _ = store.set_typed(opacity, "other".into());
    let source = r#"@fret(1)
extern width: String
extern opacity: String
export component Main() { text_input &field(value <=> width) }"#;
    let mut mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let root = mount.root();
    let field = tree.children(root)[0];
    let fallback = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.focus_mode = fret_core::FocusMode::All;
        }),
    );
    tree.append_child(root, fallback).unwrap();
    tree.set_write_bindings(
        field,
        &[(
            "value".into(),
            WriteBinding {
                path: width.id(),
                commit: CommitPolicy::Session,
            },
        )],
    );
    tree.set_focus(Some(field));
    let _ = tree.dispatch(
        root,
        InputEvent::TextCommit(" live".into()),
        Default::default(),
    );
    assert_eq!(
        store.publish_frame(&mut tree, []).unwrap().actions().len(),
        2
    );
    let _ = tree.dispatch(
        root,
        InputEvent::ImePreedit {
            text: "中文".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    let revised = source.replace("<=> width", "<=> opacity");
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mount,
        parse_blueprint(&revised).unwrap(),
    )
    .unwrap();
    assert_eq!(tree.focused(), Some(fallback));
    assert_eq!(tree.kind(field), Some(&NodeKind::Text("other".into())));
    let actions = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    assert!(
        matches!(actions.as_slice(), [UiAction::SetPath { source, path,
        mode: EditMode::Absolute(value), phase: EditPhase::Cancel, source_kind: ChangeSource::Programmatic,
        surface, channel: None, .. }] if *source == field && *path == width.id() && *surface == tree.surface_origin(root) && value.as_str() == Some("before")),
        "{actions:?}"
    );
}

#[test]
fn identical_source_reload_keeps_ime_under_anonymous_containers() {
    let source = r#"@fret(1)
extern draft: String
export component Main() {
    frame {
        frame {
            text_input(value <=> draft using .enter)
        }
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let draft_path = store.path("draft");
    assert!(store.set(draft_path, "original".into()));
    let mut mount = parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(&mut tree, &mut store, "Main", track_changes())
        .unwrap();
    let root = mount.root();
    let outer = tree.children(root)[0];
    let inner = tree.children(outer)[0];
    let editor = tree.children(inner)[0];
    mount.take_delta(&mut store);
    tree.set_focus(Some(editor));
    let _ = tree.dispatch(
        root,
        InputEvent::ImePreedit {
            text: "入力".into(),
            selection_utf16: Some(fret_core::Utf16Range::new(1, 2)),
        },
        Default::default(),
    );
    let marked = tree.marked_range_utf16(editor);
    assert!(marked.is_some());
    let draft = tree.text_edit(editor).unwrap().draft().to_owned();

    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mount,
        parse_blueprint(source).unwrap(),
    )
    .unwrap();

    assert_eq!(tree.children(root), [outer]);
    assert_eq!(tree.children(outer), [inner]);
    assert_eq!(tree.children(inner), [editor]);
    assert_eq!(tree.focused(), Some(editor));
    assert_eq!(tree.marked_range_utf16(editor), marked);
    assert_eq!(tree.text_edit(editor).unwrap().draft(), draft);
    assert!(mount.take_delta(&mut store).sessions_reset.is_empty());
    let _ = tree.dispatch(
        root,
        InputEvent::TextCommit("確定".into()),
        Default::default(),
    );
    assert_eq!(tree.marked_range_utf16(editor), None);
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "original確定");
}

#[test]
fn runtime_flow_and_theme_refreshes_keep_unkeyed_sessions() {
    use fret_core::layout::{LayoutPass, ViewportMetrics};
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let show = store.key::<bool>("show");
    let _ = store.set_typed(show, false);
    let use_dark = store.key::<bool>("use_dark");
    let _ = store.set_typed(use_dark, false);
    let mut mount = parse_blueprint(
        r#"@fret(1)
extern readonly show: Bool
extern readonly use_dark: Bool
tokens Palette { surface: Color = #ffffff }
theme dark for Palette { surface = #000000 }
export component Main() {
    text_input(value: "original", bg: $Palette.surface) @theme(apply: use_dark ? dark : Palette)
    scroll_view &scroll(axis: .y, w: 100px, h: 20px) { frame(w: 10px, h: 120px) }
    if show { frame &optional }
}
"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap()
    .mount(&mut tree, &mut store, "Main", track_changes())
    .unwrap();
    let root = mount.root();
    let [input, scroll]: [_; 2] = tree.children(root).try_into().unwrap();
    assert!(mount.named_node("optional").is_none());
    tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 80.0])));
    let bounds = tree.bounds(scroll).unwrap();
    let _ = tree.dispatch(
        root,
        fret_core::input::PointerPhase::Wheel([0.0, 10.0], Default::default()).at(
            fret_core::PointerId::Mouse,
            [bounds.x + 1.0, bounds.y + 1.0],
        ),
        Default::default(),
    );
    assert_eq!(tree.scroll_offset(scroll), [0.0, 10.0]);
    tree.set_focus(Some(input));
    let _ = tree.dispatch(
        root,
        InputEvent::ImePreedit {
            text: "草稿".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    let draft = tree.text_edit(input).unwrap().draft().to_owned();
    assert!(draft.contains("草稿"));
    mount.take_delta(&mut store);
    let _ = store.set_typed(show, true);
    mount.flush(&mut tree, &mut store).unwrap();
    let optional = mount.named_node("optional").unwrap();
    assert_eq!(tree.children(root), [input, scroll, optional]);
    assert!(store.set_typed(use_dark, true));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(input).unwrap().background, Color::BLACK);
    assert_eq!(tree.children(root)[..2], [input, scroll]);
    assert_eq!(tree.focused(), Some(input));
    assert_eq!(tree.text_edit(input).unwrap().draft(), draft);
    assert!(tree.marked_range_utf16(input).is_some());
    assert_eq!(tree.scroll_offset(scroll), [0.0, 10.0]);
    assert!(mount.take_delta(&mut store).sessions_reset.is_empty());
}
