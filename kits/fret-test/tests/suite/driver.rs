#![cfg(all(feature = "surface-audit", feature = "cpu-golden"))]

use std::time::Duration;

use fret_core::{DirtyFlags, KeyCode, Modifiers, PointerButton};
use fret_data::{DataStore, MountId, UiValue, parse_blueprint, patch::MountOptions};
use fret_test::{ClickOptions, Dt, Finder, FretTester, Role, Selector, SemanticAction, TestError};

const SOURCE: &str = r#"@fret(1)

state count: Int = 0

state roughness: Number = 0.25

export component Test() {
    col(w: 100px, h: 100px) {
        button(key: "outside", a11y_label: "Save", w: 80px, h: 20px) {
            on click => set count = count + 100
        }
        stack(key: "panel", w: 100px, h: 60px, bg: #14181c) {
            button(key: "later", a11y_label: "Save", w: 80px, h: 20px, offset_block: 20px) {
                on click => set count = count + 2
                on context_menu => set count = count + 20
            }
            button(key: "save", a11y_label: "Save", w: 80px, h: 20px, bg: #ff0000) {
                on click => set count = count + 1
                on context_menu => set count = count + 10
            }
            drag_number &rough(key: "rough", value <=> roughness, min: 0.0, max: 1.0, offset_block: 40px) {
                frame(w: 20px, h: 20px) @wire(headless::DragNumber::Handle) as part handle
                text_input(a11y_label: "Roughness", w: 60px, h: 20px) @wire(headless::DragNumber::Input) as part input
            }
        }
        stack(key: "clip", w: 100px, h: 10px, overflow: .clip) {
            button(key: "clipped", a11y_label: "Clipped", offset_block: 12px, w: 80px, h: 6px)
        }
        button(key: "zero", a11y_label: "Save", w: 0px, h: 0px)
        button(key: "offscreen", a11y_label: "Offscreen", w: 80px, h: 20px, y: 120px)
    }
}
"#;

fn tester() -> FretTester {
    FretTester::mount_with_options(
        parse_blueprint(SOURCE).unwrap(),
        "Test",
        (100.0, 100.0),
        fret_base::CONTROL_TAGS,
        DataStore::new(),
        MountOptions::default()
            .with(|options| options.namespace = Some(MountId("driver-fixture".into()))),
    )
    .unwrap()
}

#[test]
fn snapshot_joins_painted_geometry_and_semantic_tokens() {
    let mut ui = tester();
    let state = ui.get_surface_state().unwrap();
    let saves: Selector = "key:panel >> role:button[Save] >> nth=0".parse().unwrap();
    let save = state.tree().query(&saves).unwrap();
    assert_eq!(
        save.element_token,
        state.tree().query(&saves).unwrap().element_token
    );
    assert_eq!(save.label.as_deref(), Some("Save"));
    assert_eq!(state.capture_id().epoch(), state.epoch());
    let [x, y] = save.center();
    assert_eq!(
        state.frame().image().pixel(x as u32, y as u32),
        Some([255, 0, 0, 255])
    );
    assert!(
        state
            .tree()
            .query(&"part:rough::handle".parse().unwrap())
            .is_ok()
    );
    assert!(matches!(
        state.tree().query(&"role:button[Save]".parse().unwrap()),
        Err(TestError::SelectorMatch { matches: 4, .. })
    ));
    for invalid in [
        "",
        "role:missing",
        "role:button[Save",
        "nth=0",
        "key:a >>",
        "part:owner",
    ] {
        assert!(invalid.parse::<Selector>().is_err(), "{invalid}");
    }
    ui.perform(save.element_token, SemanticAction::Invoke)
        .unwrap();
    let save_node = ui.tree.find_by_key(ui.root(), "save").unwrap();
    let count = ui
        .mounted()
        .unwrap()
        .module_local_path(&ui.store, save_node, "count")
        .unwrap();
    assert_eq!(ui.store.get(count), Some(&UiValue::I64(1)));
    assert!(matches!(
        ui.input(state.capture_id()).click([x, y]),
        Err(TestError::StaleCapture)
    ));
    assert_eq!(ui.store.get(count), Some(&UiValue::I64(1)));
}

#[test]
fn splitting_a_capture_preserves_its_lease_and_pixel_buffer() {
    let mut ui = tester();
    let state = ui.get_surface_state().unwrap();
    let lease = state.capture_id();
    let pixels = state.frame().image().bytes().as_ptr();
    let (tree, frame, motion) = state.into_parts();
    assert_eq!(tree.capture_id(), lease);
    assert_eq!(motion, ui.motion_settlement());
    let image = frame.into_image();
    assert_eq!(image.bytes().as_ptr(), pixels);
    ui.input(lease).click([4.0, 4.0]).unwrap();
}

#[test]
fn scoping_orders_matches_and_secondary_click_keeps_existing_modifiers() {
    let mut ui = tester();
    let scope: Selector = "key:panel".parse().unwrap();
    let matches = ui
        .by_role(Role::Button, "Save")
        .within(scope.clone())
        .find_all()
        .unwrap();
    assert_eq!(matches.len(), 2);
    assert_eq!(matches[0].key.as_deref(), Some("save"));
    assert_eq!(matches[1].key.as_deref(), Some("later"));
    assert!(matches[0].bounds.y < matches[1].bounds.y);
    let nth = ui
        .locator(
            scope
                .clone()
                .then(Selector::by_role(Role::Button, "Save"))
                .nth(0),
        )
        .resolve()
        .unwrap();
    assert_eq!(nth.key, matches[0].key);
    let missing = ui
        .by_role(Role::Button, "Missing")
        .within(scope.clone())
        .resolve()
        .unwrap_err();
    let error = missing.to_string();
    assert!(error.contains("Visible labels and paths"), "{error}");
    assert!(error.contains("panel") && error.contains("Save"), "{error}");
    assert!(
        !error.contains("Clipped") && !error.contains("Offscreen"),
        "{error}"
    );
    let ambiguous = ui
        .by_role(Role::Button, "Save")
        .resolve()
        .unwrap_err()
        .to_string();
    assert!(
        ambiguous.contains("/zero") && ambiguous.contains("matched, hidden"),
        "{ambiguous}"
    );

    let modifiers = Modifiers {
        shift: true,
        ..Default::default()
    };
    ui.dispatch(fret_core::InputEvent::KeyUp {
        stroke: fret_core::KeyStroke::logical(KeyCode::Modifier, modifiers),
    });
    let first = Selector::by_role(Role::Button, "Save").nth(0);
    ui.locator(first)
        .within(scope)
        .click_with_options(
            ClickOptions::default()
                .with_button(PointerButton::Secondary)
                .with_modifiers(Modifiers {
                    ctrl: true,
                    ..Default::default()
                }),
        )
        .unwrap();
    assert_eq!(ui.tree.input_modifiers(), modifiers);
    let save = ui.tree.find_by_key(ui.root(), "save").unwrap();
    let count = ui
        .mounted()
        .unwrap()
        .module_local_path(&ui.store, save, "count")
        .unwrap();
    assert_eq!(ui.store.get(count), Some(&UiValue::I64(10)));
    let state = ui.get_surface_state().unwrap();
    ui.click(&Finder::Key("save"), true).unwrap();
    assert_eq!(ui.store.get(count), Some(&UiValue::I64(11)));
    assert_eq!(ui.tree.input_modifiers(), modifiers);
    assert!(matches!(
        ui.input(state.capture_id()).click([10.0, 10.0]),
        Err(TestError::StaleCapture)
    ));
    assert_eq!(ui.tree.input_modifiers(), modifiers);

    let mut unchecked = ClickOptions::default().with_modifiers(Modifiers {
        ctrl: true,
        ..Default::default()
    });
    unchecked.warn_if_missed = false;
    for (finder, expected) in [(Finder::Key("missing"), 0), (Finder::Label("Save"), 4)] {
        assert!(
            matches!(ui.click_with_options(&finder, unchecked), Err(TestError::Ambiguous { matches, .. }) if matches == expected)
        );
        assert_eq!(ui.tree.input_modifiers(), modifiers);
    }
    assert!(matches!(
        ui.click_with_options(&Finder::Key("zero"), unchecked),
        Err(TestError::Missed { .. })
    ));
    assert!(matches!(
        ui.drag(&Finder::Key("zero"), [1.0, 0.0], false),
        Err(TestError::Missed { .. })
    ));
    use fret_core::{PointerId, input::PointerPhase};
    let bounds = ui.tree.visual_bounds(save).unwrap();
    let center = [
        bounds.x + bounds.width * 0.5,
        bounds.y + bounds.height * 0.5,
    ];
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, center));
    let capture = ui.tree.pointer_capture(PointerId::Mouse).unwrap();
    assert_eq!(capture.target(), save);
    assert!(
        matches!(ui.click_with_options(&Finder::Key("later"), unchecked), Err(TestError::Missed { hit: Some(owner), .. }) if owner == save)
    );
    assert!(
        matches!(ui.drag(&Finder::Key("later"), [0.0, 8.0], false), Err(TestError::Missed { hit: Some(owner), .. }) if owner == save)
    );
    assert_eq!(ui.tree.pointer_capture(PointerId::Mouse), Some(capture));
    ui.dispatch(fret_core::InputEvent::PointerCancel {
        id: PointerId::Mouse,
    });
    assert_eq!(ui.tree.input_modifiers(), modifiers);
    assert_eq!(ui.store.get(count), Some(&UiValue::I64(11)));
}

#[test]
fn clicks_deliver_shift_range_and_ctrl_toggle_to_the_tree_view() {
    let source = r#"@fret(1)
export component Test() {
    tree_view(key: "outline", w: 120px, h: 110px, row_height: 24px,
              selection_mode: .multiple, row_template: "Row", row_capacity: 4) {
        scroll_view(w: 120px, h: 110px, axis: .y) as part viewport {
            host_slot(key: "rows", w: 100%) @wire(headless::TreeView::Content) as part content
        }
    }
}

export component Row() wraps headless::TreeView::Item {
    state row_key: String = ""
    state label: String = ""
    frame(w: 100%, h: 24px) as part item {
        text(label)
    }
}
"#;
    let mut ui = FretTester::mount(
        parse_blueprint(source).unwrap(),
        "Test",
        (120.0, 110.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    let outline = ui.tree.find_by_key(ui.root(), "outline").unwrap();
    let control = ui.base.control(outline).unwrap();
    ui.with_mount(|tree, store, base, _| {
        base.set_tree_view_rows(
            tree,
            store,
            control,
            ["A", "B", "C", "D"].map(|key| fret_base::TreeRow::new(key, key)),
        )
        .unwrap();
    })
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let selected = |ui: &FretTester| {
        ["A", "B", "C", "D"].map(|key| {
            let row = ui.base.tree_view(control).unwrap().row_node(key).unwrap();
            ui.tree
                .pseudo_state(row)
                .contains(fret_core::PseudoState::SELECTED)
        })
    };
    let row = |ui: &FretTester, key| ui.base.tree_view(control).unwrap().row_node(key).unwrap();
    let (a, c, d) = (row(&ui, "A"), row(&ui, "C"), row(&ui, "D"));
    ui.click(&Finder::Id(a), true).unwrap();
    assert_eq!(selected(&ui), [true, false, false, false]);
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    ui.dispatch(fret_core::InputEvent::KeyUp {
        stroke: fret_core::KeyStroke::logical(KeyCode::Modifier, shift),
    });
    ui.click(&Finder::Id(c), true).unwrap();
    assert_eq!(selected(&ui), [true, true, true, false]);
    assert_eq!(ui.tree.input_modifiers(), shift);
    let ctrl = ClickOptions::default().with_modifiers(Modifiers {
        ctrl: true,
        ..Default::default()
    });
    ui.click_with_options(&Finder::Id(d), ctrl).unwrap();
    assert_eq!(selected(&ui), [true, true, true, true]);
    ui.click_with_options(&Finder::Id(c), ctrl).unwrap();
    assert_eq!(selected(&ui), [true, true, false, true]);
    assert_eq!(ui.tree.input_modifiers(), shift);
}

#[test]
fn mutations_new_observations_and_foreign_surfaces_revoke_captures() {
    let mut ui = tester();
    let mut foreign = tester();
    let first = ui.get_surface_state().unwrap();
    let second = ui.get_surface_state().unwrap();
    assert_ne!(first.capture_id(), second.capture_id());
    assert!(matches!(
        ui.input(first.capture_id()).press_key(KeyCode::Tab),
        Err(TestError::StaleCapture)
    ));
    assert!(matches!(
        foreign.input(second.capture_id()).click([4.0, 4.0]),
        Err(TestError::StaleCapture)
    ));
    ui.tree.mark_dirty(ui.root(), DirtyFlags::LAYOUT);
    assert!(matches!(
        ui.input(second.capture_id()).click([4.0, 4.0]),
        Err(TestError::StaleCapture)
    ));
    let third = ui.get_surface_state().unwrap();
    ui.input(third.capture_id()).click([4.0, 4.0]).unwrap();
    assert!(matches!(
        ui.input(third.capture_id()).click([4.0, 4.0]),
        Err(TestError::StaleCapture)
    ));
}

#[test]
fn role_locator_edits_the_control_and_virtual_frames_have_exact_time() {
    let mut ui = tester();
    ui.by_role(Role::SpinButton, "Roughness")
        .set_value(0.75)
        .unwrap();
    let state = ui.get_surface_state().unwrap();
    let spin = state
        .tree()
        .query(&Selector::by_role(Role::SpinButton, "Roughness"))
        .unwrap();
    assert_eq!(spin.numeric_value, Some(0.75));
    let before = ui.elapsed();
    let monotonic_before = ui.tree.frame_monotonic_ns();
    ui.step_frames(137, Dt::hz_240()).unwrap();
    let steps = ui.step_frames(463, Dt::hz_240()).unwrap();
    assert_eq!(ui.elapsed() - before, Duration::from_millis(2500));
    assert_eq!(
        ui.tree.frame_monotonic_ns() - monotonic_before,
        2_500_000_000
    );
    assert_eq!(steps.last().elapsed(), ui.elapsed());
    assert_eq!(steps.work().layout_passes(), 0);
    assert_eq!(steps.work().paint_extractions(), 0);
    assert_eq!(steps.work().text_shapes(), Some(0));
    fret_test::assert_relayout_count!(steps.work(), 0);
    assert!(ui.dump_layout_boxes().contains("[0.0, 0.0, 80.0, 20.0]"));
}

#[test]
fn semantic_and_captured_actions_share_the_committed_surface() {
    use fret_core::semantics::SemanticsFlags;

    let source = r#"@fret(1)

state draft: String = ""

export component Main() {
    col(w: 240px, h: 220px) {
        text_input(key: "editor", value <=> draft, w: 180px, h: 24px)
        collapsible(key: "detail", default_open: false) {
            button(key: "expand", a11y_label: "Details", w: 90px, h: 24px) @wire(headless::Collapsible::Trigger) as part trigger
            frame(h: 24px) @wire(headless::Collapsible::Content) as part content
        }
        tabs(default_value: "first") {
            row(w: 240px, h: 24px) @wire(headless::Tabs::Strip) as part strip {
                frame(item_key: "first", a11y_label: "First", w: 1fr) @wire(headless::Tabs::Tab) as part tab
                frame(item_key: "second", a11y_label: "Second", w: 1fr) @wire(headless::Tabs::Tab) as part tab
            }
        }
        scroll_view(key: "scroll", axis: .y, w: 180px, h: 64px) {
            col(h: 200px) {
                frame(h: 176px)
                button(key: "end", a11y_label: "End", w: 140px, h: 24px)
            }
        }
    }
}
"#;
    let mut ui = FretTester::mount(
        parse_blueprint(source).unwrap(),
        "Main",
        (240.0, 220.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();

    ui.locate("part:detail::trigger").unwrap().expand().unwrap();
    assert!(
        ui.locate("key:expand")
            .unwrap()
            .resolve()
            .unwrap()
            .flags
            .contains(SemanticsFlags::EXPANDED)
    );
    ui.by_role(Role::Tab, "Second").select().unwrap();
    assert!(
        ui.by_role(Role::Tab, "Second")
            .resolve()
            .unwrap()
            .flags
            .contains(SemanticsFlags::SELECTED)
    );
    ui.locate("key:end").unwrap().scroll_into_view().unwrap();
    assert!(
        ui.locate("key:scroll")
            .unwrap()
            .resolve()
            .unwrap()
            .scroll_offset[1]
            > 0.0
    );

    ui.locate("key:editor").unwrap().focus().unwrap();
    let editor: Selector = "key:editor".parse().unwrap();
    let state = ui.get_semantic_state().unwrap();
    assert_eq!(
        state.focused(),
        Some(state.query(&editor).unwrap().element_token)
    );
    ui.input(state.capture_id()).type_text("draft").unwrap();
    let modifiers = ui.tree.shortcut_platform().primary_modifiers();
    let capture = ui.get_semantic_state().unwrap().capture_id();
    ui.input(capture)
        .hotkey(KeyCode::Character("a".into()), modifiers)
        .unwrap();
    let capture = ui.get_semantic_state().unwrap().capture_id();
    ui.input(capture)
        .ime_compose("とう", None, Some("東"))
        .unwrap();
    let current = ui.get_semantic_state().unwrap();
    assert_eq!(current.query(&editor).unwrap().value.as_deref(), Some("東"));
}

#[test]
fn observations_redact_private_labels_and_reject_changed_store_revisions() {
    use fret_core::semantics::SemanticsFlags;

    let source = r##"@fret(1)

extern name: String

export component Main() {
    state private_value: String = "private-value"
    col() {
        frame(key: "public", role: .button, w: 80px, h: 20px, labelled_by: &caption)
        text &caption("private-caption", key: "hidden")
        text_input(
            key: "private-field",
            test_id: "private-id",
            a11y_label: "private-label",
            value <=> private_value,
            secret: true,
            w: 80px,
            h: 20px,
        )
        text(name)
    }
}
"##;
    let mut store = DataStore::new();
    let path = store.path("name");
    assert!(store.set(path, "Before".into()));
    let mut ui = FretTester::mount_with_store(
        parse_blueprint(source).unwrap(),
        "Main",
        (100.0, 80.0),
        fret_base::CONTROL_TAGS,
        store,
    )
    .unwrap();
    let public = "key:public".parse().unwrap();
    assert_eq!(
        ui.get_semantic_state()
            .unwrap()
            .query(&public)
            .unwrap()
            .label
            .as_deref(),
        Some("private-caption")
    );
    let hidden = ui.tree.find_by_key(ui.root(), "hidden").unwrap();
    let mut semantics = ui
        .tree
        .authored_semantics(hidden)
        .cloned()
        .unwrap_or_default();
    semantics.flags.insert(SemanticsFlags::AGENT_HIDDEN);
    ui.tree
        .node_mut(hidden)
        .unwrap()
        .set_semantics(Some(semantics))
        .unwrap();

    let tree = ui.get_surface_state().unwrap().into_tree();
    assert_eq!(tree.query(&public).unwrap().label, None);
    let diagnostic = format!("{tree:?}\n{}", ui.dump_layout_boxes());
    for value in [
        "private-caption",
        "private-field",
        "private-id",
        "private-label",
        "private-value",
    ] {
        assert!(!diagnostic.contains(value), "exposed {value}");
    }
    assert!(ui.store.set(path, "After".into()));
    assert!(matches!(
        ui.input(tree.capture_id()).click([4.0, 4.0]),
        Err(TestError::StaleCapture)
    ));
}

#[test]
fn within_hides_private_metadata_and_omits_hidden_children() {
    use fret_core::semantics::SemanticsFlags;

    let mut ui = tester();
    for (key, flag) in [
        ("save", SemanticsFlags::SECRET),
        ("later", SemanticsFlags::AGENT_HIDDEN),
    ] {
        let node = ui.tree.find_by_key(ui.root(), key).unwrap();
        let mut semantics = ui
            .tree
            .authored_semantics(node)
            .cloned()
            .unwrap_or_default();
        semantics.flags.insert(flag);
        ui.tree
            .node_mut(node)
            .unwrap()
            .set_semantics(Some(semantics))
            .unwrap();
    }
    let scope: Selector = "key:panel".parse().unwrap();
    let secret = ui
        .locate("role:button")
        .unwrap()
        .within(scope.clone())
        .resolve()
        .unwrap();
    assert!(secret.flags.contains(SemanticsFlags::SECRET));
    assert!(secret.label.is_none() && secret.key.is_none() && secret.test_id.is_none());
    assert!(
        ui.by_role(Role::Button, "Save")
            .within(scope)
            .find_all()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn within_refreshes_tokens_after_a_single_use_action() {
    let mut ui = tester();
    let resolve = |ui: &mut FretTester| {
        ui.locate("key:save")
            .unwrap()
            .within("key:panel".parse().unwrap())
            .resolve()
            .unwrap()
            .element_token
    };
    let first = resolve(&mut ui);
    ui.perform(first, SemanticAction::Invoke).unwrap();
    assert!(matches!(
        ui.perform(first, SemanticAction::Invoke),
        Err(TestError::StaleCapture)
    ));
    let next = resolve(&mut ui);
    assert_ne!(first, next);
    assert!(matches!(
        ui.perform(first, SemanticAction::Invoke),
        Err(TestError::StaleCapture)
    ));
    ui.perform(next, SemanticAction::Invoke).unwrap();
}

#[test]
fn junit_formatter_escapes_attribute_values_and_is_opt_in() {
    use fret_test::{JUnitCase, write_junit_if_requested};

    let cases = [JUnitCase::new(
        "hover <menu>",
        Duration::from_millis(8),
        Some("expected \"open\" & focused\nnext line"),
    )];
    let mut output = Vec::new();
    assert!(!write_junit_if_requested(["other"], &mut output, "surface", &cases).unwrap());
    assert!(output.is_empty());
    assert!(write_junit_if_requested(["--junit"], &mut output, "surface", &cases).unwrap());
    let xml = String::from_utf8(output).unwrap();
    assert!(xml.contains("tests=\"1\" failures=\"1\" time=\"0.008000000\""));
    assert!(xml.contains("hover &lt;menu&gt;"));
    assert!(xml.contains("expected &quot;open&quot; &amp; focused&#xA;next line"));
}
