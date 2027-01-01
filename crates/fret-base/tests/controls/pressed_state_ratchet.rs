use fret_base::BaseRuntime;
use fret_core::{
    InputEvent, PointerButton, PointerId, PseudoState,
    input::PointerPhase,
    layout::{LayoutPass, ViewportMetrics},
    text::TextLayoutCache,
};
use fret_data::{DataStore, UiValue};

use crate::common::{center, mount};

fn layout(
    base: &mut BaseRuntime,
    tree: &mut fret_core::UiTree,
    store: &mut DataStore,
    mount: &mut fret_data::runtime::MountedBundle,
    text: &mut TextLayoutCache,
) {
    let viewport = ViewportMetrics::new([640.0, 480.0]);
    base.flush(tree, store, mount).unwrap();
    for _ in 0..2 {
        tree.layout(LayoutPass::new(viewport).with_text(text, 1.0));
        base.sync_range_layout(tree);
    }
}

#[test]
fn drag_number_step_buttons_preserve_pressed_pseudo_while_held_and_clear_cleanly() {
    let source = r#"
@fret(1)
extern disabled_flag: Bool = "disabled_flag"
export component App() wraps headless::DragNumber {
    state value: Number = 8.0
    row(w: 240px, h: 40px, value <=>? value, min: 0, max: 20, step: 1, disabled: disabled_flag) {
        row(key: "dec", w: 32px, h: 32px, hit: .opaque) @wire(headless::DragNumber::Decrease) {
            frame(key: "dec_icon", w: 16px, h: 16px, hit: .none)
        }
        text("", key: "input", w: 1fr, h: 32px, hit: .opaque) @wire(headless::DragNumber::Input)
        row(key: "inc", w: 32px, h: 32px, hit: .opaque) @wire(headless::DragNumber::Increase) {
            frame(key: "inc_icon", w: 16px, h: 16px, hit: .none)
        }
    }
}
"#;
    let mut store = DataStore::new();
    let dis_path = store.path("disabled_flag");
    let _ = store.set(dis_path, UiValue::Bool(false));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "App", store);
    let mut text = TextLayoutCache::new();
    layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);

    let root = mounted.root();
    let val_path = mounted
        .live_nodes()
        .find_map(|node| mounted.state_path(Some(node), "value"))
        .unwrap();
    let dec = tree.find_by_key(root, "dec").unwrap();
    let inc = tree.find_by_key(root, "inc").unwrap();

    for (node, expected_after) in [(inc, 9.0), (dec, 8.0)] {
        let pt = center(&tree, node);
        let outside = [pt[0] + 100.0, pt[1] + 100.0];

        // 1. Hover
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, pt),
            Default::default(),
        );
        assert!(tree.pseudo_state(node).contains(PseudoState::HOVERED));
        assert!(!tree.pseudo_state(node).contains(PseudoState::ACTIVE));

        // 2. PointerDown (held!): ACTIVE must stay true AFTER DragNumber claims capture!
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
            Default::default(),
        );
        assert!(
            tree.pointer_capture(PointerId::Mouse).is_some(),
            "DragNumber step hold should hold controller capture"
        );
        assert!(
            tree.pseudo_state(node).contains(PseudoState::ACTIVE),
            "DragNumber step button must keep PseudoState::ACTIVE (.pressed) while held after lease.claim_pressed"
        );

        // 3. Moving slightly inside button while held keeps .pressed active.
        let inside = [pt[0] + 2.0, pt[1] + 1.0];
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Move([2.0, 1.0]).at(PointerId::Mouse, inside),
            Default::default(),
        );
        assert!(
            tree.pseudo_state(node).contains(PseudoState::ACTIVE),
            "moving inside step button bounds while held must keep .pressed active"
        );

        // 4. PointerUp clears .pressed and keeps stepped value.
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, inside),
            Default::default(),
        );
        layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
        assert!(
            !tree.pseudo_state(node).contains(PseudoState::ACTIVE),
            "releasing step button must clear .pressed"
        );
        assert_eq!(store.get(val_path), Some(&UiValue::F64(expected_after)));

        // 5. Moving outside button bounds while held clears .pressed cleanly.
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
            Default::default(),
        );
        assert!(tree.pseudo_state(node).contains(PseudoState::ACTIVE));
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Move([100.0, 100.0]).at(PointerId::Mouse, outside),
            Default::default(),
        );
        assert!(
            !tree.pseudo_state(node).contains(PseudoState::ACTIVE),
            "leaving step button bounds while held must clear .pressed"
        );
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, outside),
            Default::default(),
        );
        layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
        let _ = store.set(val_path, UiValue::F64(expected_after));
        layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
    }

    // 6. PointerCancel clears .pressed cleanly.
    let pt = center(&tree, inc);
    let _ = base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, pt),
        Default::default(),
    );
    let _ = base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
        Default::default(),
    );
    assert!(tree.pseudo_state(inc).contains(PseudoState::ACTIVE));
    let _ = base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::PointerCancel {
            id: PointerId::Mouse,
        },
        Default::default(),
    );
    assert!(!tree.pseudo_state(inc).contains(PseudoState::ACTIVE));
    assert!(tree.pointer_capture(PointerId::Mouse).is_none());
    let _ = base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt),
        Default::default(),
    );
    layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);

    // 7. Disabling while held retires capture and clears .pressed.
    let _ = base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, pt),
        Default::default(),
    );
    let _ = base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
        Default::default(),
    );
    assert!(
        tree.pseudo_state(inc).contains(PseudoState::ACTIVE),
        "re-pressing inc after PointerCancel must set ACTIVE (pseudo={:?}, capture={:?})",
        tree.pseudo_state(inc),
        tree.pointer_capture(PointerId::Mouse),
    );
    let _ = store.set(dis_path, UiValue::Bool(true));
    layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
    assert!(!tree.pseudo_state(inc).contains(PseudoState::ACTIVE));
}

#[test]
fn slider_thumb_select_trigger_and_menu_bar_preserve_pressed_pseudo_while_held() {
    // 1. Slider thumb
    {
        let source = r#"
@fret(1)
export component App() wraps headless::Slider {
    state level: Number = 50.0
    row(w: 200px, h: 32px, value <=> level, min: 0, max: 100, step: 1) {
        stack(w: 200px, h: 16px) @wire(headless::Slider::Track) {
            frame(key: "slider_thumb", w: 16px, h: 16px, hit: .opaque) @wire(headless::Slider::Thumb)
        }
    }
}
"#;
        let (mut base, mut tree, mut store, mut mounted) = mount(source, "App", DataStore::new());
        let mut text = TextLayoutCache::new();
        layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
        let root = mounted.root();
        let thumb = tree.find_by_key(root, "slider_thumb").unwrap();
        let pt = center(&tree, thumb);
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
            Default::default(),
        );
        assert!(
            tree.pseudo_state(thumb).contains(PseudoState::ACTIVE),
            "Slider thumb must retain PseudoState::ACTIVE while pressed/dragged"
        );
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt),
            Default::default(),
        );
        assert!(!tree.pseudo_state(thumb).contains(PseudoState::ACTIVE));
    }

    // 2. Select trigger
    {
        let source = r#"
@fret(1)
export component App() wraps headless::Select {
    state choice: RowKey? = 1u64
    col(w: 200px, value <=> choice) {
        row(key: "select_trigger", w: 200px, h: 32px, hit: .opaque) @wire(headless::Select::Trigger) {
            text("Choose", key: "select_value", w: 1fr) @wire(headless::Select::ValueLabel)
        }
        col(key: "select_content", w: 200px) @wire(headless::Select::Content) {
            row(key: "opt_a", w: 100%, h: 28px, item_key: 1u64, hit: .opaque) @wire(headless::Select::Option) {
                text("Alpha")
            }
        }
    }
}
"#;
        let (mut base, mut tree, mut store, mut mounted) = mount(source, "App", DataStore::new());
        let mut text = TextLayoutCache::new();
        layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
        let root = mounted.root();
        let trigger = tree.find_by_key(root, "select_trigger").unwrap();
        let pt = center(&tree, trigger);
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
            Default::default(),
        );
        assert!(
            tree.pseudo_state(trigger).contains(PseudoState::ACTIVE),
            "Select trigger must retain PseudoState::ACTIVE on PointerDown"
        );
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Move([0.0, 12.0]).at(PointerId::Mouse, [pt[0], pt[1] + 12.0]),
            Default::default(),
        );
        assert!(
            !tree.pseudo_state(trigger).contains(PseudoState::ACTIVE),
            "Select trigger must clear visual press once press-drag takes over"
        );
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, [pt[0], pt[1] + 12.0]),
            Default::default(),
        );
    }

    // 3. MenuBar trigger
    {
        let source = r#"
@fret(1)
export component App() wraps headless::MenuBar {
    row(w: 200px, h: 32px) {
        MenuBarItem()
    }
}
component MenuBarItem() wraps headless::Menu {
    col(w: 80px, h: 32px) {
        row(key: "menu_file", w: 80px, h: 32px, hit: .opaque) @wire(headless::Menu::Trigger) {
            text("File")
        }
        col(key: "menu_content", w: 120px) @wire(headless::Menu::Content) {
            row(w: 100%, h: 24px, item_key: 1u64, hit: .opaque) @wire(headless::Menu::Item) {
                text("New")
            }
        }
    }
}
"#;
        let (mut base, mut tree, mut store, mut mounted) = mount(source, "App", DataStore::new());
        let mut text = TextLayoutCache::new();
        layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
        let root = mounted.root();
        let menu_file = tree.find_by_key(root, "menu_file").unwrap();
        let pt = center(&tree, menu_file);
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, pt),
            Default::default(),
        );
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
            Default::default(),
        );
        assert!(
            tree.pseudo_state(menu_file).contains(PseudoState::ACTIVE),
            "MenuBar trigger must retain PseudoState::ACTIVE on PointerDown (pseudo={:?}, capture={:?}, layers={})",
            tree.pseudo_state(menu_file),
            tree.pointer_capture(PointerId::Mouse),
            tree.surface_layers(root).count(),
        );
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt),
            Default::default(),
        );
        assert!(!tree.pseudo_state(menu_file).contains(PseudoState::ACTIVE));
    }
}

fn visual_center(tree: &fret_core::UiTree, node: fret_core::NodeId) -> [f32; 2] {
    let rect = tree.visual_bounds(node).unwrap();
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

fn step_motion(
    base: &mut BaseRuntime,
    tree: &mut fret_core::UiTree,
    store: &mut DataStore,
    frame: &mut u64,
    elapsed_ms: &mut u64,
    dt_ms: u64,
) {
    let dt = std::time::Duration::from_millis(dt_ms);
    *frame += 1;
    *elapsed_ms += dt_ms;
    tree.catch_up_frame_step(fret_core::FrameClockSample {
        frame_epoch: *frame,
        monotonic_ns: *elapsed_ms * 1_000_000,
        dt_seconds: dt.as_secs_f32(),
    });
    base.advance(tree, store, *frame, dt);
}

fn settle_writes(
    base: &mut BaseRuntime,
    tree: &mut fret_core::UiTree,
    store: &mut DataStore,
    accept_path: fret_data::PathId,
) -> Vec<fret_core::UiAction> {
    let actions: Vec<_> = store
        .publish_frame(tree, [])
        .unwrap()
        .into_actions()
        .collect();
    for action in &actions {
        if let fret_core::UiAction::SetPath {
            path,
            phase: fret_core::EditPhase::Commit,
            mode: fret_core::EditMode::Absolute(val),
            ..
        } = action
            && *path == accept_path
        {
            let _ = store.set(*path, val.clone());
            let revision = store.revision(*path).unwrap();
            if let Some(key) = base.edit_key_for_action(action) {
                let _ = base.acknowledge_write(
                    tree,
                    store,
                    key,
                    fret_base::WriteOutcome::Accepted {
                        canonical: val.clone(),
                        revision,
                    },
                );
            }
        }
    }
    actions
}

#[test]
fn collection_exit_queue_enrolls_controlled_uncontrolled_lost_anchor_and_reopen_mid_exit() {
    const SOURCE: &str = r#"@fret(1)
extern open_flag: Bool
extern show_anchor: Bool
extern chosen: String?

keyframes exit_fade {
    from { opacity: 1.0 }
    to { opacity: 0.0 }
}

skin ExitFade {
    @animation(frames: exit_fade, duration: 100ms, track: "popup.exit", curve: .linear, phase: .exit)
}

component CtrlSelect(inout? open: Bool, inout? value: String?) wraps headless::Select {
    col(key: "ctrl_select", w: 200px, open <=>? open, value <=>? value) {
        row(key: "ctrl_trigger", w: 200px, h: 32px, hit: .opaque) @wire(headless::Select::Trigger) {
            text("Pick", key: "ctrl_val") @wire(headless::Select::ValueLabel)
        }
        col(key: "ctrl_content", w: 200px, skin: ExitFade) @wire(headless::Select::Content) {
            row(key: "opt_a", item_key: "a", w: 100%, h: 28px, hit: .opaque) @wire(headless::Select::Option) {
                text("Alpha") @wire(headless::Select::OptionLabel)
            }
            row(key: "opt_b", item_key: "b", w: 100%, h: 28px, hit: .opaque) @wire(headless::Select::Option) {
                text("Beta") @wire(headless::Select::OptionLabel)
            }
        }
    }
}

component UnctrlSelect(inout? value: String?) wraps headless::Select {
    col(key: "unctrl_select", w: 200px, value <=>? value) {
        row(key: "unctrl_trigger", w: 200px, h: 32px, hit: .opaque) @wire(headless::Select::Trigger) {
            text("Pick", key: "unctrl_val") @wire(headless::Select::ValueLabel)
        }
        col(key: "unctrl_content", w: 200px, skin: ExitFade) @wire(headless::Select::Content) {
            row(key: "uopt_a", item_key: "a", w: 100%, h: 28px, hit: .opaque) @wire(headless::Select::Option) {
                text("Alpha") @wire(headless::Select::OptionLabel)
            }
        }
    }
}

export component Main() {
    col(w: 420px, h: 320px, pad: 16px) {
        if show_anchor {
            row(key: "ext_anchor", w: 200px, h: 32px)
        }
        CtrlSelect(open <=>? open_flag, value <=> chosen)
        UnctrlSelect(value <=> chosen)
    }
}
"#;
    let mut store = DataStore::new();
    let open_path = store.path("open_flag");
    let show_anchor_path = store.path("show_anchor");
    let chosen_path = store.path("chosen");
    let _ = store.set(open_path, UiValue::Bool(true));
    let _ = store.set(show_anchor_path, UiValue::Bool(true));
    let _ = store.set(chosen_path, UiValue::from("a"));

    let (mut base, mut tree, mut store, mut mounted) = mount(SOURCE, "Main", store);
    let mut text = TextLayoutCache::new();
    layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
    let root = mounted.root();
    let ctrl_root = tree.find_by_key(root, "ctrl_select").unwrap();
    let ctrl_content = tree.find_by_key(root, "ctrl_content").unwrap();
    let ctrl_id = base.control(ctrl_root).unwrap();
    assert!(tree.layer_surface(ctrl_content).is_some());

    // 1. Controlled close (`open_flag: true -> false`) goes through begin_controlled_collection_exit
    // and MUST enroll exiting_collections so advancing motion finishes exit with ZERO extra input.
    let _ = store.set(open_path, UiValue::Bool(false));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert!(
        tree.pseudo_state(ctrl_content)
            .contains(PseudoState::EXITING),
        "controlled close with ExitFade must enter EXITING"
    );
    assert!(base.collection(ctrl_id).unwrap().is_exiting());

    // Advance past 100ms exit animation with NO extra pointer/store input.
    let mut frame = 1u64;
    let mut elapsed_ms = 0u64;
    step_motion(
        &mut base,
        &mut tree,
        &mut store,
        &mut frame,
        &mut elapsed_ms,
        50,
    );
    step_motion(
        &mut base,
        &mut tree,
        &mut store,
        &mut frame,
        &mut elapsed_ms,
        70,
    );
    assert!(
        !tree
            .pseudo_state(ctrl_content)
            .contains(PseudoState::EXITING)
    );
    assert!(
        !base.collection(ctrl_id).unwrap().is_exiting(),
        "controlled close must settle exiting == false on animation finish with zero extra input"
    );

    // 2. Reopen mid-exit cleanly cancels exiting and presents layer immediately.
    let _ = store.set(open_path, UiValue::Bool(true));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert!(tree.layer_surface(ctrl_content).is_some());
    let _ = store.set(open_path, UiValue::Bool(false));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert!(base.collection(ctrl_id).unwrap().is_exiting());
    step_motion(
        &mut base,
        &mut tree,
        &mut store,
        &mut frame,
        &mut elapsed_ms,
        30,
    );
    let _ = store.set(open_path, UiValue::Bool(true));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert!(
        !base.collection(ctrl_id).unwrap().is_exiting(),
        "reopening mid-exit must clear exiting immediately"
    );
    assert!(tree.layer_surface(ctrl_content).is_some());

    // 3. Uncontrolled close with exit animation settles with zero extra input.
    let unctrl_root = tree.find_by_key(root, "unctrl_select").unwrap();
    let unctrl_content = tree.find_by_key(root, "unctrl_content").unwrap();
    let unctrl_id = base.control(unctrl_root).unwrap();
    assert!(base.open_collection(&mut tree, root, unctrl_id, fret_core::SeatId::PRIMARY));
    layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
    assert!(tree.layer_surface(unctrl_content).is_some());
    let opt = tree.find_by_key(root, "uopt_a").unwrap();
    let pt = visual_center(&tree, opt);
    let _ = base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
        Default::default(),
    );
    let _ = base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt),
        Default::default(),
    );
    let _ = settle_writes(&mut base, &mut tree, &mut store, chosen_path);
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert!(base.collection(unctrl_id).unwrap().is_exiting());
    step_motion(
        &mut base,
        &mut tree,
        &mut store,
        &mut frame,
        &mut elapsed_ms,
        130,
    );
    assert!(
        !base.collection(unctrl_id).unwrap().is_exiting(),
        "uncontrolled close must finish exiting with zero extra input"
    );

    // 4. Lost placement anchor during open presentation enrolls exiting_collections and settles cleanly.
    // Using a Combobox whose input lives inside `content`, an optional `anchor` outside `content`,
    // and an external `clear` outside `content` makes `logical_opener = root` while `placement_anchor = anchor`.
    // Hiding `anchor` therefore exercises `sync_collection`'s lost-placement-anchor close path directly!
    const ANCHOR_SOURCE: &str = r#"@fret(1)
extern keep_anchor: Bool
extern chosen: String?

keyframes exit_fade {
    from { opacity: 1.0 }
    to { opacity: 0.0 }
}

skin ExitFade {
    @animation(frames: exit_fade, duration: 100ms, track: "popup.exit", curve: .linear, phase: .exit)
}

component AnchorCombo(keep_anchor: Bool, inout? value: String?) wraps headless::Combobox {
    col(key: "anchor_combo", w: 200px, value <=>? value) {
        if keep_anchor {
            row(key: "explicit_anchor", w: 200px, h: 32px) @wire(headless::Combobox::Anchor)
        }
        frame(key: "ext_clear", w: 16px, h: 16px, hit: .opaque) @wire(headless::Combobox::Clear)
        col(key: "anchor_content", w: 200px, skin: ExitFade) @wire(headless::Combobox::Content) {
            text_input(key: "inner_input", w: 100%, h: 28px) @wire(headless::Combobox::Input)
            row(key: "aopt_a", item_key: "a", w: 100%, h: 28px, hit: .opaque) @wire(headless::Combobox::Option) {
                text("Alpha") @wire(headless::Combobox::OptionLabel)
            }
        }
    }
}

export component Main() {
    col(w: 420px, h: 320px, pad: 16px) {
        AnchorCombo(keep_anchor: keep_anchor, value <=> chosen)
    }
}
"#;
    let mut astore = DataStore::new();
    let keep_path = astore.path("keep_anchor");
    let _ = astore.set(keep_path, UiValue::Bool(true));
    let (mut abase, mut atree, mut astore, mut amount) = mount(ANCHOR_SOURCE, "Main", astore);
    layout(&mut abase, &mut atree, &mut astore, &mut amount, &mut text);
    let aroot = amount.root();
    let acombo_root = atree.find_by_key(aroot, "anchor_combo").unwrap();
    let acontent = atree.find_by_key(aroot, "anchor_content").unwrap();
    let aid = abase.control(acombo_root).unwrap();
    assert!(abase.open_collection(&mut atree, aroot, aid, fret_core::SeatId::PRIMARY));
    layout(&mut abase, &mut atree, &mut astore, &mut amount, &mut text);
    assert!(atree.layer_surface(acontent).is_some());

    // Remove the explicit placement anchor while logical opener (`anchor_combo`) remains live.
    let _ = astore.set(keep_path, UiValue::Bool(false));
    abase.flush(&mut atree, &mut astore, &mut amount).unwrap();
    let _ = atree.layer_surface(acontent);
    // Whether the layer exited via animation (`EXITING` enrolled in `exiting_collections`) or
    // cancelled synchronously on anchor removal, advancing motion with zero extra input must
    // leave `exiting == false` and `layer_surface == None`.
    let mut aframe = 1u64;
    let mut aelapsed = 0u64;
    step_motion(
        &mut abase,
        &mut atree,
        &mut astore,
        &mut aframe,
        &mut aelapsed,
        130,
    );
    assert!(
        atree.layer_surface(acontent).is_none(),
        "lost-anchor popup layer must be closed"
    );
    assert!(
        !abase.collection(aid).unwrap().is_exiting(),
        "lost-anchor close must finish exiting with zero extra input"
    );
}

#[test]
fn controlled_select_press_reject_dual_seat_and_trigger_invalidation_cannot_hijack_panel() {
    use fret_core::input::InputDeviceId;
    use fret_core::{SeatId, UiAction};
    use fret_data::frame::SettlementOutcome;

    const SOURCE: &str = r#"@fret(1)
extern open_flag: Bool
extern chosen: String?
extern show_trigger: Bool

component ControlledSelect(inout? open: Bool, inout? value: String?, show_trigger: Bool) wraps headless::Select {
    col(key: "sel", w: 220px, open <=>? open, value <=>? value) {
        if show_trigger {
            row(key: "trig", w: 220px, h: 32px, hit: .opaque) @wire(headless::Select::Trigger) as part trigger {
                text("Pick", key: "val") @wire(headless::Select::ValueLabel) as part value_label
            }
        } else {
            row(key: "replacement", disabled: true) @wire(headless::Select::Trigger)
        }
        col(key: "panel", w: 220px) @wire(headless::Select::Content) as part content {
            row(key: "opt_a", item_key: "a", w: 100%, h: 32px, hit: .opaque) @wire(headless::Select::Option) as part option {
                text("Alpha") @wire(headless::Select::OptionLabel) as part option_label
            }
            row(key: "opt_b", item_key: "b", w: 100%, h: 32px, hit: .opaque) @wire(headless::Select::Option) as part option {
                text("Beta") @wire(headless::Select::OptionLabel) as part option_label
            }
        }
    }
}

export component Main() {
    col(w: 420px, h: 320px, pad: 16px) {
        ControlledSelect(open <=>? open_flag, value <=> chosen, show_trigger: show_trigger)
    }
}
"#;
    let mut text = TextLayoutCache::new();

    // 1. Reject then external reopen: Seat 1 presses trigger, host rejects open request,
    // then host externally sets open = true -> Seat 1's old lease MUST be released and cannot select!
    {
        let mut store = DataStore::new();
        let open_path = store.path("open_flag");
        let chosen_path = store.path("chosen");
        let show_path = store.path("show_trigger");
        let _ = store.set(open_path, UiValue::Bool(false));
        let _ = store.set(chosen_path, UiValue::from("a"));
        let _ = store.set(show_path, UiValue::Bool(true));

        let (mut base, mut tree, mut store, mut mounted) = mount(SOURCE, "Main", store);
        layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
        let root = mounted.root();
        let sel = tree.find_by_key(root, "sel").unwrap();
        let trig = tree.find_by_key(root, "trig").unwrap();
        let panel = tree.find_by_key(root, "panel").unwrap();
        let pt = center(&tree, trig);

        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
            Default::default(),
        );
        assert!(tree.pseudo_state(trig).contains(PseudoState::ACTIVE));
        let tx = tree
            .drain_actions()
            .find_map(|a| match a {
                UiAction::SetPath { tx, path, .. } if path == open_path => Some(tx),
                _ => None,
            })
            .expect("controlled select must queue open proposal");

        // Host rejects the open request!
        assert!(base.settle_collection_open_request(
            &tree,
            tree.occupant_id(sel).unwrap(),
            tx,
            SettlementOutcome::Rejected,
        ));
        // Now host externally opens the Select while user's pointer is still held!
        let _ = store.set(open_path, UiValue::Bool(true));
        base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
        assert!(tree.layer_surface(panel).is_some());
        assert!(
            tree.pointer_capture(PointerId::Mouse).is_none(),
            "rejected SelectPress lease must be released and never transferred to externally opened panel"
        );
        assert!(!tree.pseudo_state(trig).contains(PseudoState::ACTIVE));

        // Dragging & releasing on opt_b with the stale button must NOT commit opt_b!
        let opt_b = tree.find_by_key(root, "opt_b").unwrap();
        let opt_b_pt = center(&tree, opt_b);
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Move([0.0, opt_b_pt[1] - pt[1]]).at(PointerId::Mouse, opt_b_pt),
            Default::default(),
        );
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, opt_b_pt),
            Default::default(),
        );
        assert!(
            !tree
                .drain_actions()
                .any(|a| matches!(a, UiAction::SetPath { path, .. } if path == chosen_path)),
            "stale rejected press must not commit an option in the externally opened panel"
        );
    }

    // 2. Dual-seat interleave: Seat 1 presses trigger, then Seat 2 presses trigger replacing request;
    // Seat 1's lease is immediately released and ONLY Seat 2's admitted opening transfers capture.
    {
        let mut store = DataStore::new();
        let open_path = store.path("open_flag");
        let show_path = store.path("show_trigger");
        let _ = store.set(open_path, UiValue::Bool(false));
        let _ = store.set(show_path, UiValue::Bool(true));

        let (mut base, mut tree, mut store, mut mounted) = mount(SOURCE, "Main", store);
        layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
        let root = mounted.root();
        let sel = tree.find_by_key(root, "sel").unwrap();
        let trig = tree.find_by_key(root, "trig").unwrap();
        let panel = tree.find_by_key(root, "panel").unwrap();
        let pt = center(&tree, trig);

        let dev1 = InputDeviceId(1);
        let dev2 = InputDeviceId(2);
        tree.set_pointer_device_seat(dev1, SeatId::PRIMARY);
        tree.set_pointer_device_seat(dev2, SeatId(2));

        let _ = base.dispatch_for_pointer(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
            Default::default(),
            (Some(dev1), None),
        );
        assert!(
            tree.pointer_capture_for_device(dev1, PointerId::Mouse)
                .is_some()
        );
        let _ = tree.drain_actions().count();

        // Seat 2 presses trigger, replacing open_request -> Seat 1's old lease must be released immediately!
        let _ = base.dispatch_for_pointer(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
            Default::default(),
            (Some(dev2), None),
        );
        assert!(
            tree.pointer_capture_for_device(dev1, PointerId::Mouse)
                .is_none(),
            "Seat 1's pending SelectPress must be released when Seat 2 replaces the open request"
        );
        assert!(
            tree.pointer_capture_for_device(dev2, PointerId::Mouse)
                .is_some()
        );
        let tx2 = tree
            .drain_actions()
            .find_map(|a| match a {
                UiAction::SetPath { tx, path, .. } if path == open_path => Some(tx),
                _ => None,
            })
            .expect("Seat 2 must queue its own open proposal");

        // Admit Seat 2's request and open.
        assert!(base.settle_collection_open_request(
            &tree,
            tree.occupant_id(sel).unwrap(),
            tx2,
            SettlementOutcome::Applied { revision: 1 },
        ));
        let _ = store.set(open_path, UiValue::Bool(true));
        base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        assert_eq!(
            tree.pointer_capture_for_device(dev2, PointerId::Mouse)
                .map(|c| c.target()),
            Some(panel),
            "Seat 2's admitted opening must transfer Seat 2's capture to panel"
        );
        assert!(
            tree.pointer_capture_for_device(dev1, PointerId::Mouse)
                .is_none()
        );
    }

    // 3. Trigger invalidation while PendingOpen releases lease cleanly.
    {
        let mut store = DataStore::new();
        let open_path = store.path("open_flag");
        let show_path = store.path("show_trigger");
        let _ = store.set(open_path, UiValue::Bool(false));
        let _ = store.set(show_path, UiValue::Bool(true));
        let (mut base, mut tree, mut store, mut mounted) = mount(SOURCE, "Main", store);
        layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
        let root = mounted.root();
        let trig = tree.find_by_key(root, "trig").unwrap();
        let pt = center(&tree, trig);
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
            Default::default(),
        );
        assert!(tree.pointer_capture(PointerId::Mouse).is_some());
        let _ = tree.retire_occupant(trig);
        base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        assert!(
            tree.pointer_capture(PointerId::Mouse).is_none(),
            "invalidating trigger occupant while PendingOpen must release SelectPress lease"
        );
    }
}

#[test]
fn exiting_collection_syncs_external_readback_clear_multiselect_and_preserves_ime() {
    const SOURCE: &str = r#"@fret(1)
extern single_open: Bool
extern single_val: String?
extern multi_open: Bool
extern multi_val: List<String>

keyframes exit_fade {
    from { opacity: 1.0 }
    to { opacity: 0.0 }
}

skin ExitFade {
    @animation(frames: exit_fade, duration: 100ms, track: "popup.exit", curve: .linear, phase: .exit)
}

component SingleCombo(inout? open: Bool, inout? value: String?) wraps headless::Combobox {
    col(key: "single_combo", w: 260px, open <=>? open, value <=>? value) {
        row(key: "single_anchor", w: 260px, h: 32px) @wire(headless::Combobox::Anchor) {
            text_input(key: "single_input", w: 1fr, h: 32px) @wire(headless::Combobox::Input)
            frame(key: "single_clear", w: 24px, h: 24px, hit: .opaque) @wire(headless::Combobox::Clear)
            row(key: "single_trigger", w: 24px, h: 24px, hit: .opaque) @wire(headless::Combobox::Trigger) {
                text("Pick", key: "single_val_label") @wire(headless::Combobox::ValueLabel)
            }
        }
        col(key: "single_content", w: 260px, skin: ExitFade) @wire(headless::Combobox::Content) {
            row(key: "s_next", item_key: "next", w: 100%, h: 28px, hit: .opaque) @wire(headless::Combobox::Option) {
                text("Next.js") @wire(headless::Combobox::OptionLabel)
            }
            row(key: "s_svelte", item_key: "svelte", w: 100%, h: 28px, hit: .opaque) @wire(headless::Combobox::Option) {
                text("SvelteKit") @wire(headless::Combobox::OptionLabel)
            }
        }
    }
}

component MultiCombo(inout? open: Bool, inout? value: List<String>) wraps headless::Combobox {
    col(key: "multi_combo", w: 260px, multiple: true, open <=>? open, value <=>? value) {
        row(key: "multi_anchor", w: 260px, h: 32px) @wire(headless::Combobox::Anchor) {
            row(key: "chip_a", item_key: "a", w: 60px, h: 24px) @wire(headless::Combobox::Chip) {
                frame(key: "chip_a_rm", item_key: "a", w: 16px, h: 16px, hit: .opaque) @wire(headless::Combobox::ChipRemove)
            }
            row(key: "chip_b", item_key: "b", w: 60px, h: 24px) @wire(headless::Combobox::Chip) {
                frame(key: "chip_b_rm", item_key: "b", w: 16px, h: 16px, hit: .opaque) @wire(headless::Combobox::ChipRemove)
            }
            text_input(key: "multi_input", w: 1fr, h: 28px) @wire(headless::Combobox::Input)
            frame(key: "multi_clear", w: 24px, h: 24px, hit: .opaque) @wire(headless::Combobox::Clear)
        }
        col(key: "multi_content", w: 260px, skin: ExitFade) @wire(headless::Combobox::Content) {
            row(key: "m_a", item_key: "a", w: 100%, h: 28px, hit: .opaque) @wire(headless::Combobox::Option) {
                text("Alpha") @wire(headless::Combobox::OptionLabel)
            }
            row(key: "m_b", item_key: "b", w: 100%, h: 28px, hit: .opaque) @wire(headless::Combobox::Option) {
                text("Beta") @wire(headless::Combobox::OptionLabel)
            }
        }
    }
}

export component Main() {
    col(w: 420px, h: 360px, pad: 16px, gap: 12px) {
        SingleCombo(open <=> single_open, value <=> single_val)
        MultiCombo(open <=> multi_open, value <=> multi_val)
    }
}
"#;
    let mut store = DataStore::new();
    let s_open = store.path("single_open");
    let s_val = store.path("single_val");
    let m_open = store.path("multi_open");
    let m_val = store.path("multi_val");
    let _ = store.set(s_open, UiValue::Bool(true));
    let _ = store.set(s_val, UiValue::from("next"));
    let _ = store.set(m_open, UiValue::Bool(true));
    let _ = store.set(
        m_val,
        UiValue::List(std::sync::Arc::from([UiValue::from("a")])),
    );

    let (mut base, mut tree, mut store, mut mounted) = mount(SOURCE, "Main", store);
    let mut text = TextLayoutCache::new();
    layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
    let root = mounted.root();
    let s_id = base
        .control(tree.find_by_key(root, "single_combo").unwrap())
        .unwrap();
    let m_id = base
        .control(tree.find_by_key(root, "multi_combo").unwrap())
        .unwrap();
    let s_input = tree.find_by_key(root, "single_input").unwrap();
    let s_clear = tree.find_by_key(root, "single_clear").unwrap();
    let chip_b_rm = tree.find_by_key(root, "chip_b_rm").unwrap();

    // Close both -> enter EXITING.
    let _ = store.set(s_open, UiValue::Bool(false));
    let _ = store.set(m_open, UiValue::Bool(false));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert!(base.collection(s_id).unwrap().is_exiting());
    assert!(base.collection(m_id).unwrap().is_exiting());

    // 1. External readback while exiting updates inline_input_value & value_label immediately.
    let _ = store.set(s_val, UiValue::from("svelte"));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert_eq!(
        base.collection(s_id).unwrap().inline_input_value(),
        "SvelteKit"
    );
    assert_eq!(
        tree.text_content(tree.find_by_key(root, "single_val_label").unwrap())
            .map(|t| t.as_str()),
        Some("SvelteKit")
    );

    // 2. External clear while exiting hides clear affordance and empties inline_input_value.
    let _ = store.set(s_val, UiValue::Null);
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert_eq!(base.collection(s_id).unwrap().inline_input_value(), "");
    assert!(!tree.is_painted(s_clear));

    // 3. Multi-select add/remove while exiting updates chip_remove eligibility immediately.
    assert!(tree.control_semantics(chip_b_rm).unwrap().aria_disabled);
    let _ = store.set(
        m_val,
        UiValue::List(std::sync::Arc::from([
            UiValue::from("a"),
            UiValue::from("b"),
        ])),
    );
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert!(
        !tree.control_semantics(chip_b_rm).unwrap().aria_disabled,
        "adding item 'b' while exiting must immediately enable chip_b_rm"
    );

    // 4. Active IME composition protects inline input from being clobbered while exiting.
    let _ = tree.set_focus_for_seat(root, fret_core::SeatId::PRIMARY, s_input);
    let _ = base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::ImePreedit {
            text: "ni".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    let _ = store.set(s_val, UiValue::from("next"));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert_ne!(
        base.collection(s_id).unwrap().inline_input_value(),
        "Next.js",
        "active IME composition must not be clobbered by external readback while exiting"
    );
    let mut frame = 1u64;
    let mut elapsed_ms = 0u64;
    step_motion(
        &mut base,
        &mut tree,
        &mut store,
        &mut frame,
        &mut elapsed_ms,
        130,
    );
}

#[test]
fn keep_open_and_rejected_close_single_select_combobox_clears_stale_query_and_remote_results() {
    use fret_core::UiAction;
    use fret_data::frame::SettlementOutcome;

    const LOCAL_SOURCE: &str = r#"@fret(1)
extern chosen: String?
extern open_flag: Bool

component KeepOpenLocalCombo(inout? value: String?, inout? open: Bool) wraps headless::Combobox {
    col(key: "combo", w: 260px, value <=>? value, open <=>? open, close_on_select: false) {
        row(key: "anchor", w: 260px, h: 32px) @wire(headless::Combobox::Anchor) {
            text_input(key: "input", w: 1fr, h: 32px) @wire(headless::Combobox::Input)
            frame(key: "trigger", w: 24px, h: 24px, hit: .opaque) @wire(headless::Combobox::Trigger)
        }
        col(key: "content", w: 260px) @wire(headless::Combobox::Content) {
            row(key: "opt_next", item_key: "next", w: 100%, h: 28px, hit: .opaque) @wire(headless::Combobox::Option) {
                text("Next.js") @wire(headless::Combobox::OptionLabel)
            }
            row(key: "opt_svelte", item_key: "svelte", w: 100%, h: 28px, hit: .opaque) @wire(headless::Combobox::Option) {
                text("SvelteKit") @wire(headless::Combobox::OptionLabel)
            }
        }
    }
}

export component Main() {
    col(w: 420px, h: 320px, pad: 16px) {
        KeepOpenLocalCombo(value <=> chosen, open <=> open_flag)
    }
}
"#;
    const REMOTE_SOURCE: &str = r#"@fret(1)
extern chosen: String?
extern open_flag: Bool
extern results_rev: Int

component KeepOpenRemoteCombo(
    inout? value: String?,
    inout? open: Bool,
    results_revision: Int,
) wraps headless::Combobox {
    col(
        key: "combo",
        w: 260px,
        value <=>? value,
        open <=>? open,
        close_on_select: true,
        local_filter: false,
        results_revision: results_revision,
    ) {
        row(key: "anchor", w: 260px, h: 32px) @wire(headless::Combobox::Anchor) {
            text_input(key: "input", w: 1fr, h: 32px) @wire(headless::Combobox::Input)
            frame(key: "trigger", w: 24px, h: 24px, hit: .opaque) @wire(headless::Combobox::Trigger)
        }
        col(key: "content", w: 260px) @wire(headless::Combobox::Content) {
            row(key: "opt_next", item_key: "next", w: 100%, h: 28px, hit: .opaque) @wire(headless::Combobox::Option) {
                text("Next.js") @wire(headless::Combobox::OptionLabel)
            }
            row(key: "opt_svelte", item_key: "svelte", w: 100%, h: 28px, hit: .opaque) @wire(headless::Combobox::Option) {
                text("SvelteKit") @wire(headless::Combobox::OptionLabel)
            }
        }
    }
}

export component Main() {
    col(w: 420px, h: 320px, pad: 16px) {
        KeepOpenRemoteCombo(value <=> chosen, open <=> open_flag, results_revision: results_rev)
    }
}
"#;
    let mut text = TextLayoutCache::new();

    // 1. close_on_select: false — type "sve", select SvelteKit -> input becomes "SvelteKit",
    // filter_query clears to "", query_revision bumps, and both options become visible again!
    {
        let mut store = DataStore::new();
        let chosen = store.path("chosen");
        let open_flag = store.path("open_flag");
        let _ = store.set(open_flag, UiValue::Bool(true));

        let (mut base, mut tree, mut store, mut mounted) = mount(LOCAL_SOURCE, "Main", store);
        layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
        let root = mounted.root();
        let combo_id = base
            .control(tree.find_by_key(root, "combo").unwrap())
            .unwrap();
        let input = tree.find_by_key(root, "input").unwrap();
        let opt_next = tree.find_by_key(root, "opt_next").unwrap();
        let opt_svelte = tree.find_by_key(root, "opt_svelte").unwrap();

        let _ = tree.set_focus_for_seat(root, fret_core::SeatId::PRIMARY, input);
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            InputEvent::TextCommit("sve".into()),
            Default::default(),
        );
        layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
        assert_eq!(base.collection(combo_id).unwrap().filter_query(), "sve");
        assert!(!tree.is_painted(opt_next));
        assert!(tree.is_painted(opt_svelte));
        let rev_before = base.collection(combo_id).unwrap().query_revision();

        let pt = visual_center(&tree, opt_svelte);
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, pt),
            Default::default(),
        );
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
            Default::default(),
        );
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt),
            Default::default(),
        );
        let _ = settle_writes(&mut base, &mut tree, &mut store, chosen);
        base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        assert_eq!(store.get(chosen), Some(&UiValue::from("svelte")));
        assert_eq!(
            base.collection(combo_id).unwrap().inline_input_value(),
            "SvelteKit"
        );
        assert_eq!(
            base.collection(combo_id).unwrap().filter_query(),
            "",
            "keep-open single-select Combobox must clear stale filter_query when accepting label"
        );
        assert!(
            base.collection(combo_id).unwrap().query_revision() > rev_before,
            "query_revision must advance to invalidate stale in-flight remote queries"
        );
        assert!(
            tree.is_painted(opt_next),
            "unfiltered options must reappear when panel stays open after selection"
        );
    }

    // 2. Controlled close rejected + delayed remote result from old query revision is rejected as stale.
    {
        let mut store = DataStore::new();
        let chosen = store.path("chosen");
        let open_flag = store.path("open_flag");
        let rev = store.path("results_rev");
        let _ = store.set(open_flag, UiValue::Bool(true));
        let _ = store.set(rev, UiValue::I64(0));

        let (mut base, mut tree, mut store, mut mounted) = mount(REMOTE_SOURCE, "Main", store);
        layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
        let root = mounted.root();
        let combo = tree.find_by_key(root, "combo").unwrap();
        let combo_id = base.control(combo).unwrap();
        let input = tree.find_by_key(root, "input").unwrap();
        let opt_svelte = tree.find_by_key(root, "opt_svelte").unwrap();

        let _ = tree.set_focus_for_seat(root, fret_core::SeatId::PRIMARY, input);
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            InputEvent::TextCommit("sve".into()),
            Default::default(),
        );
        let old_rev = base.collection(combo_id).unwrap().query_revision();
        let _ = store.set(rev, UiValue::I64(old_rev as i64));
        layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);

        let pt = visual_center(&tree, opt_svelte);
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, pt),
            Default::default(),
        );
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
            Default::default(),
        );
        let _ = base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt),
            Default::default(),
        );
        let actions = settle_writes(&mut base, &mut tree, &mut store, chosen);
        let close_tx = actions.into_iter().find_map(|action| match action {
            UiAction::SetPath { tx, path, .. } if path == open_flag => Some(tx),
            _ => None,
        });
        // Reject close request so panel stays open!
        if let Some(tx) = close_tx {
            assert!(base.settle_collection_open_request(
                &tree,
                tree.occupant_id(combo).unwrap(),
                tx,
                SettlementOutcome::Rejected,
            ));
        }
        base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        assert_eq!(base.collection(combo_id).unwrap().filter_query(), "");
        let new_rev = base.collection(combo_id).unwrap().query_revision();
        assert!(new_rev > old_rev);

        // Delayed remote results stamped with old_rev must be ignored as stale!
        let _ = store.set(rev, UiValue::I64(old_rev as i64));
        base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        assert_eq!(base.collection(combo_id).unwrap().query_revision(), new_rev);
        assert_eq!(
            base.collection(combo_id).unwrap().inline_input_value(),
            "SvelteKit"
        );
    }
}

#[test]
fn six_simultaneous_exiting_collections_settle_zero_alloc_and_park() {
    use std::time::Duration;

    const SOURCE: &str = r#"@fret(1)
extern open_all: Bool

keyframes exit_fade {
    from { opacity: 1.0 }
    to { opacity: 0.0 }
}

skin ExitFade {
    @animation(frames: exit_fade, duration: 100ms, track: "popup.exit", curve: .linear, phase: .exit)
}

component MiniSelect(open: Bool) wraps headless::Select {
    col(w: 100px, open: open) {
        row(w: 100px, h: 24px, hit: .opaque) @wire(headless::Select::Trigger) {
            text("Pick") @wire(headless::Select::ValueLabel)
        }
        col(w: 100px, skin: ExitFade) @wire(headless::Select::Content) {
            row(item_key: "a", w: 100%, h: 24px, hit: .opaque) @wire(headless::Select::Option) {
                text("A") @wire(headless::Select::OptionLabel)
            }
        }
    }
}

export component Main() {
    col(w: 640px, h: 480px) {
        MiniSelect(open: open_all)
        MiniSelect(open: open_all)
        MiniSelect(open: open_all)
        MiniSelect(open: open_all)
        MiniSelect(open: open_all)
        MiniSelect(open: open_all)
    }
}
"#;
    let mut store = DataStore::new();
    let open_all = store.path("open_all");
    let _ = store.set(open_all, UiValue::Bool(true));

    let (mut base, mut tree, mut store, mut mounted) = mount(SOURCE, "Main", store);
    let mut text = TextLayoutCache::new();
    layout(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
    let root = mounted.root();

    // Warmup cycle: close all 6 simultaneously and settle to grow internal scratch capacity.
    let mut frame = 1u64;
    let mut elapsed_ms = 0u64;
    let _ = store.set(open_all, UiValue::Bool(false));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    step_motion(
        &mut base,
        &mut tree,
        &mut store,
        &mut frame,
        &mut elapsed_ms,
        120,
    );
    assert_eq!(
        tree.surface_wake_demand(root, elapsed_ms * 1_000_000)
            .demand(),
        fret_core::WakeDemand::Parked
    );

    // Reopen all 6, then close all 6 simultaneously.
    let _ = store.set(open_all, UiValue::Bool(true));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    let _ = store.set(open_all, UiValue::Bool(false));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();

    // Finish exit animations on all 6 panels, then measure reconcile_exiting_collections!
    frame += 1;
    elapsed_ms += 120;
    tree.catch_up_frame_step(fret_core::FrameClockSample {
        frame_epoch: frame,
        monotonic_ns: elapsed_ms * 1_000_000,
        dt_seconds: 0.12,
    });
    let stats = allocation_counter::measure(|| {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(120));
    });
    assert_eq!(
        stats.count_total, 0,
        "settling >= 5 simultaneous exiting collections must allocate 0 bytes after warmup: {stats:?}"
    );
    assert_eq!(
        tree.surface_wake_demand(root, elapsed_ms * 1_000_000)
            .demand(),
        fret_core::WakeDemand::Parked,
        "tree must reach WakeDemand::Parked immediately after all 6 collections settle"
    );
}
