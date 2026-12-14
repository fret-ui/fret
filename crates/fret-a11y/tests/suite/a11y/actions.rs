use crate::fixtures::{access_id, node, request, spawn_box, spawn_input, update};
use fret_a11y::accesskit::{Action, ActionData, Role};
use fret_a11y::{Accessibility, ActionResult};
use fret_core::behaviors::{Layer, LayerKind};
use fret_core::semantics::{
    SemanticActionRequest, SemanticsActions, SemanticsNode, SemanticsNumeric, SemanticsRole,
};
use fret_core::text::TextLayoutCache;
use fret_core::{
    ActionId, ChangeSource, CommitPolicy, EditMode, EditPhase, InputEvent, NodeKind, PathId,
    UiAction, UiTree, UiValue, WriteBinding,
};

#[test]
fn descendant_actions_follow_ancestor_context_bindings_and_scroll_policy() {
    use fret_core::EventKind;
    use fret_core::layout::Overflow;

    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let group = spawn_box(&mut tree);
    let row = spawn_box(&mut tree);
    tree.append_child(root, group).unwrap();
    tree.append_child(group, row).unwrap();
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let initial = update(&mut bridge, &tree, root, &mut text);
    assert!(!node(&initial, access_id(&bridge, row)).supports_action(Action::ShowContextMenu));
    assert!(!node(&initial, access_id(&bridge, row)).supports_action(Action::ScrollIntoView));
    tree.set_event_actions(root, &[(EventKind::ContextMenu, ActionId(9))]);
    tree.node_mut(root)
        .and_then(|mut node| node.edit_style(|s| s.overflow_y = Overflow::Scroll))
        .unwrap();
    let available = update(&mut bridge, &tree, root, &mut text);
    let projected = node(&available, access_id(&bridge, row));
    assert!(projected.supports_action(Action::ShowContextMenu));
    assert!(projected.supports_action(Action::ScrollIntoView));

    tree.node_mut(group)
        .and_then(|mut node| node.edit_style(|s| s.stop_propagation = true))
        .unwrap();
    let blocked = update(&mut bridge, &tree, root, &mut text);
    assert!(!node(&blocked, access_id(&bridge, row)).supports_action(Action::ShowContextMenu));
    tree.set_event_actions(group, &[(EventKind::ContextMenu, ActionId(10))]);
    let local = update(&mut bridge, &tree, root, &mut text);
    assert!(node(&local, access_id(&bridge, row)).supports_action(Action::ShowContextMenu));
    tree.set_event_actions(group, &[]);
    tree.node_mut(root)
        .and_then(|mut node| node.edit_style(|s| s.overflow_y = Overflow::Visible))
        .unwrap();
    let removed = update(&mut bridge, &tree, root, &mut text);
    let projected = node(&removed, access_id(&bridge, row));
    assert!(!projected.supports_action(Action::ShowContextMenu));
    assert!(!projected.supports_action(Action::ScrollIntoView));
}

#[test]
fn accessibility_focuses_and_edits_a_different_root_from_the_last_pointer_event() {
    use fret_core::PointerId;
    let mut tree = UiTree::new();
    let first = spawn_box(&mut tree);
    let second = spawn_box(&mut tree);
    let input = spawn_input(&mut tree, second, "before");
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    update(&mut bridge, &tree, second, &mut text);
    let move_mouse = InputEvent::PointerMove {
        id: PointerId::Mouse,
        delta: [1.0, 1.0],
        point: [1.0, 1.0],
    };
    let _ = tree.dispatch(first, move_mouse.clone(), Default::default());
    assert_eq!(
        bridge.action(&mut tree, request(&bridge, input, Action::Focus, None)),
        ActionResult::Handled
    );
    assert_eq!(tree.focused(), Some(input));
    assert!(tree.is_text_editing(input));

    let _ = tree.dispatch(first, move_mouse, Default::default());
    assert_eq!(
        bridge.action(
            &mut tree,
            request(
                &bridge,
                input,
                Action::SetValue,
                Some(ActionData::Value("更新".into()))
            )
        ),
        ActionResult::TextEdited(input)
    );
    assert_eq!(tree.kind(input), Some(&NodeKind::Text("更新".into())));
    assert!(tree.is_text_editing(input));
}

#[test]
fn static_separator_projects_horizontal_without_adjustment_actions() {
    let mut tree = UiTree::new();
    let separator = spawn_box(&mut tree);
    let semantics = |role| {
        SemanticsNode::new(role).with(|sem| {
            sem.actions = SemanticsActions::SET_VALUE
                | SemanticsActions::INCREMENT
                | SemanticsActions::DECREMENT;
            sem.numeric = Some(SemanticsNumeric {
                value: 4.0,
                min: 0.0,
                max: 10.0,
                step: 1.0,
            });
        })
    };
    tree.node_mut(separator)
        .unwrap()
        .set_semantics(Some(semantics(SemanticsRole::Separator)))
        .unwrap();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut text = TextLayoutCache::new();
    let initial = update(&mut bridge, &tree, separator, &mut text);
    let projected = node(&initial, access_id(&bridge, separator));
    assert_eq!(projected.role(), Role::Splitter);
    assert_eq!(
        projected.orientation(),
        Some(fret_a11y::accesskit::Orientation::Horizontal)
    );
    assert_eq!(projected.numeric_value(), None);
    for (action, data) in [
        (Action::SetValue, Some(ActionData::NumericValue(5.0))),
        (Action::Increment, None),
        (Action::Decrement, None),
    ] {
        assert!(!projected.supports_action(action));
        assert_eq!(
            bridge.action(&mut tree, request(&bridge, separator, action, data)),
            ActionResult::Ignored
        );
    }

    tree.node_mut(separator)
        .unwrap()
        .set_semantics(Some(semantics(SemanticsRole::Splitter)))
        .unwrap();
    let delta = update(&mut bridge, &tree, separator, &mut text);
    let splitter = node(&delta, access_id(&bridge, separator));
    assert_eq!(splitter.numeric_value(), Some(4.0));
    assert!(splitter.supports_action(Action::Increment));
}

#[test]
fn numeric_actions_validate_capabilities_and_publish_programmatic_binding_changes() {
    let mut tree = UiTree::new();
    let number = spawn_box(&mut tree);
    tree.node_mut(number)
        .and_then(|mut node| {
            node.set_semantics(Some(SemanticsNode::new(SemanticsRole::SpinButton).with(
                |node| {
                    node.actions = SemanticsActions::INCREMENT;
                    node.numeric = Some(SemanticsNumeric {
                        value: 9.0,
                        min: 0.0,
                        max: 10.0,
                        step: 2.0,
                    });
                },
            )))
        })
        .unwrap();
    tree.set_write_bindings(
        number,
        &[(
            "value".into(),
            WriteBinding {
                path: PathId(7),
                commit: CommitPolicy::Enter,
            },
        )],
    );
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let first = update(&mut bridge, &tree, number, &mut text);
    let projected = node(&first, access_id(&bridge, number));
    assert_eq!(projected.numeric_value(), Some(9.0));
    assert!(!projected.supports_action(Action::Decrement));
    assert_eq!(
        bridge.action(&mut tree, request(&bridge, number, Action::Decrement, None)),
        ActionResult::Ignored
    );
    let invalid = request(
        &bridge,
        number,
        Action::SetValue,
        Some(ActionData::NumericValue(f64::NAN)),
    );
    assert_eq!(bridge.action(&mut tree, invalid), ActionResult::Ignored);
    let ActionResult::Widget(request) =
        bridge.action(&mut tree, request(&bridge, number, Action::Increment, None))
    else {
        panic!("expected numeric action");
    };
    assert_eq!(request.target, number);
    assert!(tree.edit_semantic_value(
        number,
        request.target,
        request.action,
        UiValue::F64(request.numeric.unwrap())
    ));
    assert!(
        matches!(tree.pending_actions(), [UiAction::SetPath { source, path: PathId(7),
        mode: EditMode::Absolute(UiValue::F64(10.0)), phase: EditPhase::Commit, source_kind: ChangeSource::Programmatic,
        surface, channel: None, .. }] if *source == number && *surface == tree.surface_origin(number))
    );
}

#[test]
fn spin_button_numeric_actions_do_not_follow_the_text_replacement_path() {
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let input = spawn_input(&mut tree, root, "4");
    let spin = |numeric| fret_core::semantics::ControlSemantics {
        role: SemanticsRole::SpinButton,
        actions: SemanticsActions::INCREMENT | SemanticsActions::DECREMENT,
        numeric,
        ..Default::default()
    };
    tree.set_control_semantics(
        input,
        Some(spin(Some(SemanticsNumeric {
            value: 4.0,
            min: 0.0,
            max: 10.0,
            step: 2.0,
        }))),
    );
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let first = update(&mut bridge, &tree, root, &mut TextLayoutCache::new());
    for (action, capability, value) in [
        (Action::Increment, SemanticsActions::INCREMENT, 6.0),
        (Action::Decrement, SemanticsActions::DECREMENT, 2.0),
    ] {
        assert!(node(&first, access_id(&bridge, input)).supports_action(action));
        assert_eq!(
            bridge.action(&mut tree, request(&bridge, input, action, None)),
            ActionResult::Widget(SemanticActionRequest::new(
                &tree,
                input,
                capability,
                Some(value)
            ))
        );
        assert_eq!(
            bridge.action(
                &mut tree,
                request(
                    &bridge,
                    input,
                    action,
                    Some(ActionData::NumericValue(value))
                )
            ),
            ActionResult::Ignored
        );
        assert_eq!(tree.text_edit(input).unwrap().draft(), "4");
    }
    assert!(tree.set_accessibility_focus(root, input));
    assert!(tree.set_text_selection_utf16(input, [0, 1]));
    update(&mut bridge, &tree, root, &mut TextLayoutCache::new());
    assert_eq!(
        bridge.action(
            &mut tree,
            request(
                &bridge,
                input,
                Action::ReplaceSelectedText,
                Some(ActionData::Value("7".into()))
            )
        ),
        ActionResult::TextEdited(input)
    );
    assert_eq!(tree.text_edit(input).unwrap().draft(), "7");
    tree.set_control_semantics(input, Some(spin(None)));
    let mixed = update(&mut bridge, &tree, root, &mut TextLayoutCache::new());
    let mixed = node(&mixed, access_id(&bridge, input));
    assert_eq!(mixed.numeric_value(), None);
    assert!(mixed.supports_action(Action::Increment));
    assert_eq!(
        bridge.action(&mut tree, request(&bridge, input, Action::Increment, None)),
        ActionResult::Widget(SemanticActionRequest::new(
            &tree,
            input,
            SemanticsActions::INCREMENT,
            None
        )),
    );
}

#[test]
fn external_controls_receive_validated_semantic_requests_without_write_bindings() {
    let mut tree = UiTree::new();
    let number = spawn_box(&mut tree);
    tree.node_mut(number)
        .and_then(|mut node| {
            node.set_semantics(Some(SemanticsNode::new(SemanticsRole::SpinButton).with(
                |node| {
                    node.actions = SemanticsActions::ACTIVATE
                        | SemanticsActions::SET_VALUE
                        | SemanticsActions::INCREMENT
                        | SemanticsActions::DECREMENT;
                    node.numeric = Some(SemanticsNumeric {
                        value: 6.0,
                        min: 0.0,
                        max: 10.0,
                        step: 1.0,
                    });
                },
            )))
        })
        .unwrap();
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    update(&mut bridge, &tree, number, &mut text);
    for (native, data, action, numeric) in [
        (Action::Click, None, SemanticsActions::ACTIVATE, None),
        (
            Action::Increment,
            None,
            SemanticsActions::INCREMENT,
            Some(7.0),
        ),
        (
            Action::Decrement,
            None,
            SemanticsActions::DECREMENT,
            Some(5.0),
        ),
        (
            Action::SetValue,
            Some(ActionData::NumericValue(12.0)),
            SemanticsActions::SET_VALUE,
            Some(10.0),
        ),
    ] {
        assert_eq!(
            bridge.action(&mut tree, request(&bridge, number, native, data)),
            ActionResult::Widget(SemanticActionRequest {
                target: number,
                semantics_id: tree.semantics_id(number),
                action,
                numeric
            },)
        );
    }
    assert!(tree.pending_actions().is_empty());
    assert_eq!(
        bridge.action(
            &mut tree,
            request(
                &bridge,
                number,
                Action::SetValue,
                Some(ActionData::NumericValue(f64::NAN))
            )
        ),
        ActionResult::Ignored
    );

    let modal = spawn_box(&mut tree);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        number,
        Layer::new(modal, LayerKind::Modal).with(|layer| {
            layer.block_shortcuts = true;
        }),
    ))
    .unwrap();
    assert_eq!(
        bridge.action(&mut tree, request(&bridge, number, Action::Increment, None)),
        ActionResult::Ignored
    );
    assert!(tree.pending_actions().is_empty());
}
