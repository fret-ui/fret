use fret_core::{ChangeSource, PseudoState, UiTree};
use fret_data::{
    DataStore,
    blueprint::parse_blueprint,
    patch::{mount_blueprint, patch_blueprint},
};
use fret_render::Color;

#[test]
fn disabled_binding_updates_input_semantics_and_cascade_in_one_flush() {
    let source = r#"@fret(1)
extern readonly locked: Bool
action apply()
skin Disabled { when .disabled { bg: #112233 } }
export component Main() {
    button &target(disabled: locked, skin: Disabled) { on click => emit apply(); text("Apply") }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let locked = store.key::<bool>("locked");
    let _ = store.set_typed(locked, false);
    let mut mounted = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let node = tree.children(mounted.root())[0];
    for (locked_out, background) in [
        (true, Color::from_srgb8(17, 34, 51, 255)),
        (false, Color::TRANSPARENT),
    ] {
        let _ = store.set_typed(locked, locked_out);
        mounted.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.style(node).unwrap().background, background);
        assert_eq!(
            tree.pseudo_state(node).contains(PseudoState::DISABLED),
            locked_out
        );
        assert_eq!(tree.activate_semantic(mounted.root(), node), !locked_out);
    }
}

#[test]
fn static_disabled_applies_cascade_on_initial_mount_and_patch() {
    let disabled_src = r#"@fret(1)
action apply()
skin Disabled { when .disabled { bg: #112233 } }
export component Main() {
    button &target(disabled: true, skin: Disabled) { on click => emit apply(); text("Apply") }
}"#;
    let enabled_src = r#"@fret(1)
action apply()
skin Disabled { when .disabled { bg: #112233 } }
export component Main() {
    button &target(disabled: false, skin: Disabled) { on click => emit apply(); text("Apply") }
}"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mounted = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(disabled_src).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let node = tree.children(mounted.root())[0];
    assert_eq!(
        tree.style(node).unwrap().background,
        Color::from_srgb8(17, 34, 51, 255)
    );
    assert!(tree.pseudo_state(node).contains(PseudoState::DISABLED));

    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mounted,
        parse_blueprint(enabled_src).unwrap(),
    )
    .unwrap();
    assert_eq!(tree.style(node).unwrap().background, Color::TRANSPARENT);
    assert!(!tree.pseudo_state(node).contains(PseudoState::DISABLED));

    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mounted,
        parse_blueprint(disabled_src).unwrap(),
    )
    .unwrap();
    assert_eq!(
        tree.style(node).unwrap().background,
        Color::from_srgb8(17, 34, 51, 255)
    );
}

#[test]
fn declarative_double_click_routes_a_trigger_to_the_authored_row() {
    use fret_core::{
        UiAction,
        input::{PointerButton, PointerId, PointerPhase},
        layout::{LayoutPass, ViewportMetrics},
    };

    let source = parse_blueprint(
        r#"@fret(1)
action studio_open() = "studio.open"
export component Main() {
    row &target(w: 100px, h: 24px) {
        on double_click => emit studio_open()
        text("Scene", w: 80px, h: 24px)
    }
}
"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = mount_blueprint(&mut tree, &mut store, source, "Main", None).unwrap();
    let root = mount.root();
    let row = tree.children(root)[0];
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 30.0])));
    let button = PointerButton::Primary;
    let click = |tree: &mut UiTree| {
        for phase in [PointerPhase::Down(button), PointerPhase::Up(button)] {
            let response = tree.dispatch(
                root,
                phase.at(PointerId::Mouse, [5.0, 5.0]),
                Default::default(),
            );
            assert_eq!(response.target, Some(row));
        }
    };
    click(&mut tree);
    assert!(
        store
            .publish_frame(&mut tree, [])
            .unwrap()
            .actions()
            .is_empty()
    );
    click(&mut tree);
    let [
        UiAction::Trigger {
            source,
            action,
            source_kind,
            ..
        },
    ] = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>()[..]
    else {
        panic!("expected one double-click trigger");
    };
    assert_eq!(source, row);
    assert_eq!(source_kind, ChangeSource::Mouse);
    assert_eq!(store.action_interner().resolve(action), Some("studio.open"));
}

#[test]
fn authored_hud_can_pass_through_and_style_a_composite_press() {
    use fret_core::input::{PointerButton, PointerId, PointerPhase};
    use fret_core::layout::{LayoutPass, ViewportMetrics};
    use fret_render::{Color, Rect};
    let doc = |stop| {
        parse_blueprint(&format!(
            r##"@fret(1)
action wheel() = "hud.wheel"
action activate() = "hud.activate"
skin Trigger {{ when .pressed {{ bg: #336699 }} }}
export component Main() {{
    col &hud(w: 100px, h: 60px, hit: .passthrough) {{
        on wheel => emit wheel()
        row &trigger(skin: Trigger, w: 45px, h: 20px, stop_propagation: {stop}) {{
            on click => emit activate()
            frame &icon(w: 15px, h: 20px)
            text &label("Run", w: 30px, h: 20px)
        }}
    }}
}}
"##
        ))
        .unwrap()
    };
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = mount_blueprint(&mut tree, &mut store, doc(true), "Main", None).unwrap();
    let root = mount.root();
    let trigger = tree.children(tree.children(root)[0])[0];
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 60.0])));
    assert_eq!(tree.bounds(trigger), Some(Rect::new(0.0, 0.0, 45.0, 20.0)));
    let pointer = PointerId::Mouse;
    let down = PointerPhase::Down(PointerButton::Primary);
    let up = PointerPhase::Up(PointerButton::Primary);
    let wheel = PointerPhase::Wheel([0.0, 16.0], Default::default());
    assert!(
        !tree
            .dispatch(root, down.at(pointer, [70.0, 15.0]), Default::default())
            .consumed
    );
    assert!(
        !tree
            .dispatch(root, up.at(pointer, [70.0, 15.0]), Default::default())
            .consumed
    );
    assert!(
        !tree
            .dispatch(root, wheel.at(pointer, [9.0, 10.0]), Default::default())
            .consumed
    );
    let _ = tree.dispatch(root, down.at(pointer, [9.0, 10.0]), Default::default());
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.style(trigger).unwrap().background,
        Color::from_srgb8(51, 102, 153, 255)
    );
    let _ = tree.dispatch(root, up.at(pointer, [24.0, 10.0]), Default::default());
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(trigger).unwrap().background, Color::TRANSPARENT);
    let actions = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    assert!(
        matches!(actions.as_slice(), [fret_core::UiAction::Trigger { source, action, .. }]
            if *source == trigger && store.action_interner().resolve(*action) == Some("hud.activate"))
    );
    patch_blueprint(&mut tree, &mut store, &mut mount, doc(false)).unwrap();
    assert!(
        tree.dispatch(root, wheel.at(pointer, [9.0, 10.0]), Default::default())
            .consumed
    );
    let actions = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    let hud = tree.children(root)[0];
    assert!(
        matches!(actions.as_slice(), [fret_core::UiAction::Trigger { source, action, .. }]
            if *source == hud && store.action_interner().resolve(*action) == Some("hud.wheel"))
    );
}
