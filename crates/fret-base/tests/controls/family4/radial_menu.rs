use super::helpers::{SOURCE, Ui};
use fret_core::{
    InputEvent, PointerButton, PointerId, PseudoState, SeatId, behaviors::FocusScope,
    behaviors::Interaction,
};
use fret_data::UiValue;

const WHEEL: &str = r#"@fret(1)
extern original: Bool = "one"
export component Main() {
    out aimed: String? = &dial.selected_item
    out position: Int? = &dial.selected_index
    col {
        row(key: "before", focusable: true, w: 60px, h: 30px)
        radial_menu &dial(key: "dial", w: 200px, h: 200px, deadzone: 12) {
            row &east(key: "east", item_key: original ? "east" : "other") @wire(headless::RadialMenu::Item) as part item
            row &south(key: "south", item_key: "south") @wire(headless::RadialMenu::Item) as part item
            row &west(key: "west", item_key: "west") @wire(headless::RadialMenu::Item) as part item
            row &north(key: "north", item_key: "north") @wire(headless::RadialMenu::Item) as part item
        }
    }
}"#;

fn assert_sample(ui: &Ui, expected: Option<(&str, i64)>) {
    assert_eq!(
        ui.mount.named_output("aimed"),
        Some(&expected.map_or(UiValue::Null, |(key, _)| key.into()))
    );
    assert_eq!(
        ui.mount.named_output("position"),
        Some(&expected.map_or(UiValue::Null, |(_, index)| index.into()))
    );
}

fn flush_sample(ui: &mut Ui, expected: Option<(&str, i64)>) {
    ui.base
        .flush(&mut ui.tree, &mut ui.store, &mut ui.mount)
        .unwrap();
    assert_sample(ui, expected);
}

fn aim(ui: &mut Ui, seat: SeatId, direction: [f32; 2]) {
    let root = ui.root();
    let dial = ui.base.control(ui.node("dial")).unwrap();
    ui.base
        .aim_radial_menu(&mut ui.tree, root, seat, dial, direction, 0.1);
}

#[test]
fn radial_aim_holds_the_current_sector_near_the_boundary() {
    let mut ui = Ui::new(WHEEL);
    let surface = ui.root();
    let dial = ui.base.control(ui.node("dial")).unwrap();
    for (degrees, expected) in [
        (40.0_f32, "east"),
        (47.0, "east"),
        (50.0, "south"),
        (43.0, "south"),
        (40.0, "east"),
    ] {
        let (y, x) = degrees.to_radians().sin_cos();
        assert_eq!(
            ui.base
                .aim_radial_menu(&mut ui.tree, surface, SeatId::PRIMARY, dial, [x, y], 0.0),
            Some(ui.node(expected)),
            "direction {degrees} degrees"
        );
        flush_sample(&mut ui, Some((expected, i64::from(expected == "south"))));
    }
}

#[test]
fn pointer_only_capture_loss_on_up_clears_radial_without_committing() {
    let mut ui = Ui::new(WHEEL);
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    let root = ui.root();
    let dial = ui.node("dial");
    let east = ui.node("east");
    let scope = ui.node("before");
    let [x, y] = ui.center("dial");
    let point = [x + 60.0, y];
    ui.dispatch(InputEvent::PointerDown { id, button, point });
    assert_eq!(
        ui.tree.pointer_capture(id).map(|capture| capture.target),
        Some(dial)
    );
    assert!(ui.tree.pseudo_state(east).contains(PseudoState::SELECTED));
    flush_sample(&mut ui, Some(("east", 0)));
    let up = InputEvent::PointerUp { id, button, point };
    let snapshot = ui.base.capture_input(&ui.tree, &up);
    ui.tree.set_focus_scope(
        scope,
        Some(FocusScope {
            trap_pointer: true,
            ..Default::default()
        }),
    );
    assert!(ui.tree.set_focus_in(root, scope));
    assert!(!ui.tree.can_interact_in(root, dial, Interaction::Pointer));
    assert!(ui.tree.can_interact_in(root, east, Interaction::Activate));
    let mut response = ui.tree.dispatch(root, up.clone(), Default::default());
    ui.base.route_input(
        &mut ui.tree,
        &mut ui.store,
        root,
        &up,
        snapshot,
        &mut response,
    );
    assert!(ui.tree.pointer_capture(id).is_none());
    assert!(!ui.tree.pseudo_state(east).contains(PseudoState::SELECTED));
    flush_sample(&mut ui, None);
    assert_ne!(ui.value("dial").as_str(), Some("east"));
    assert!(
        ui.store
            .publish_frame(&mut ui.tree, [])
            .unwrap()
            .actions
            .is_empty()
    );
}

#[test]
fn radial_cancel_uses_explicit_seat_and_window_blur_clears_the_surface() {
    let mut ui = Ui::new(WHEEL);
    let root = ui.root();
    let dial = ui.base.control(ui.node("dial")).unwrap();
    let east = ui.node("east");
    let west = ui.node("west");
    let alternate = SeatId(7);
    assert_eq!(ui.tree.focused_for_seat(alternate), None);
    for (seat, direction, sector) in [(SeatId::PRIMARY, 1.0, east), (alternate, -1.0, west)] {
        assert_eq!(
            ui.base
                .aim_radial_menu(&mut ui.tree, root, seat, dial, [direction, 0.0], 0.1),
            Some(sector)
        );
    }
    flush_sample(&mut ui, Some(("east", 0)));
    ui.dispatch(InputEvent::Cancel {
        seat: alternate,
        device: fret_core::input::ActiveInputDevice::Gamepad,
    });
    assert!(ui.tree.pseudo_state(east).contains(PseudoState::SELECTED));
    assert!(!ui.tree.pseudo_state(west).contains(PseudoState::SELECTED));
    assert_eq!(
        ui.base
            .aim_radial_menu(&mut ui.tree, root, alternate, dial, [-1.0, 0.0], 0.1),
        Some(west)
    );
    flush_sample(&mut ui, Some(("east", 0)));
    assert!(ui.tree.pseudo_state(west).contains(PseudoState::SELECTED));
    assert!(ui.tree.set_focus_for_seat(root, alternate, ui.node("dial")));
    ui.dispatch(InputEvent::Confirm {
        seat: alternate,
        device: fret_core::input::ActiveInputDevice::Gamepad,
    });
    flush_sample(&mut ui, Some(("east", 0)));
    assert_eq!(ui.value("dial").as_str(), Some("west"));
    assert!(!ui.tree.pseudo_state(west).contains(PseudoState::SELECTED));
    aim(&mut ui, alternate, [-1., 0.]);
    ui.dispatch(InputEvent::WindowFocus(false));
    flush_sample(&mut ui, None);
    for sector in [east, west] {
        assert!(!ui.tree.pseudo_state(sector).contains(PseudoState::SELECTED));
    }
}

#[test]
fn radial_release_does_not_reelect_a_filtered_sector_by_angle() {
    for explicit in [true, false] {
        let mut ui = Ui::new(SOURCE);
        let root = ui.root();
        let east = ui.node("east");
        let [x, y] = ui.center("dial");
        let point = if explicit {
            ui.center("east")
        } else {
            [x + 60.0, y]
        };
        if explicit {
            assert_eq!(ui.tree.hit_test(root, point), Some(east));
        }
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        ui.dispatch(InputEvent::PointerDown { id, button, point });
        assert!(ui.tree.pointer_capture(id).is_some());
        let filter = |node, _| node != east;
        ui.base.dispatch(
            &mut ui.tree,
            &mut ui.store,
            root,
            InputEvent::PointerUp { id, button, point },
            fret_core::input::DispatchOptions::default().with_hit_filter(&filter),
        );
        assert_eq!(ui.value("dial"), &UiValue::Null);
        assert!(ui.tree.pointer_capture(id).is_none());
    }
}

#[test]
fn radial_pointer_switches_and_terminal_events_publish_only_changed_samples() {
    use fret_core::{ActiveInputDevice, KeyCode};
    let mut ui = Ui::new(WHEEL);
    let [x, y] = ui.center("dial");
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    let motion = |point| InputEvent::PointerMove {
        id,
        point,
        delta: [0.; 2],
    };
    assert_sample(&ui, None);
    ui.dispatch(InputEvent::PointerDown {
        id,
        button,
        point: [x + 60., y],
    });
    flush_sample(&mut ui, Some(("east", 0)));
    let revision = ui.store.value_revision();
    ui.dispatch(motion([x + 60., y + 1.]));
    flush_sample(&mut ui, Some(("east", 0)));
    assert_eq!(ui.store.value_revision(), revision);
    ui.dispatch(motion([x, y + 60.]));
    flush_sample(&mut ui, Some(("south", 1)));
    ui.dispatch(motion([x, y]));
    flush_sample(&mut ui, None);
    ui.dispatch(motion([x + 60., y]));
    flush_sample(&mut ui, Some(("east", 0)));
    ui.dispatch(InputEvent::PointerUp {
        id,
        button,
        point: [x + 60., y],
    });
    flush_sample(&mut ui, None);
    for event in [
        crate::common::key_down(KeyCode::Escape),
        InputEvent::Cancel {
            seat: SeatId::PRIMARY,
            device: ActiveInputDevice::Gamepad,
        },
        InputEvent::Confirm {
            seat: SeatId::PRIMARY,
            device: ActiveInputDevice::Gamepad,
        },
    ] {
        assert!(ui.tree.set_focus_in(ui.root(), ui.node("dial")));
        aim(&mut ui, SeatId::PRIMARY, [0., 1.]);
        flush_sample(&mut ui, Some(("south", 1)));
        ui.dispatch(event);
        flush_sample(&mut ui, None);
    }
}

#[test]
fn radial_route_revocation_and_rebound_keys_retire_the_previous_aim() {
    let mut ui = Ui::new(WHEEL);
    aim(&mut ui, SeatId::PRIMARY, [1., 0.]);
    flush_sample(&mut ui, Some(("east", 0)));
    ui.set("one", false);
    flush_sample(&mut ui, None);
    ui.set("one", true);
    flush_sample(&mut ui, None);
    aim(&mut ui, SeatId::PRIMARY, [1., 0.]);
    flush_sample(&mut ui, Some(("east", 0)));
    ui.tree.set_active_stack_scope(
        ui.node("dial"),
        Some(fret_core::InputRoutePolicy::EngineOnly),
    );
    ui.pump(0);
    assert_sample(&ui, None);
}

fn reload(ui: &mut Ui, source: &str) {
    ui.base
        .reload(
            &mut ui.tree,
            &mut ui.store,
            &mut ui.mount,
            fret_data::parse_blueprint(source).unwrap(),
        )
        .unwrap();
}

#[test]
fn radial_reload_retires_both_samples_before_publishing_new_writebacks() {
    let source = WHEEL
        .replace(
            "    out aimed",
            r#"    state a: String = ""
    state b: String = ""
    out aimed"#,
        )
        .replace("&dial(", "&dial(value <=> a, ");
    let mut ui = Ui::new(&source);
    aim(&mut ui, SeatId::PRIMARY, [1., 0.]);
    flush_sample(&mut ui, Some(("east", 0)));
    reload(&mut ui, &source.replace("value <=> a", "value <=> b"));
    assert_sample(&ui, None);
    flush_sample(&mut ui, None);
    assert!(
        !ui.tree
            .pseudo_state(ui.node("east"))
            .contains(PseudoState::SELECTED)
    );
}

#[test]
fn radial_session_reset_publishes_null_without_a_reload() {
    let mut ui = Ui::new(WHEEL);
    aim(&mut ui, SeatId::PRIMARY, [1., 0.]);
    flush_sample(&mut ui, Some(("east", 0)));
    let mut delta = fret_data::patch::MountDelta::default();
    delta.sessions_reset.push(ui.node("dial"));
    ui.base
        .reconcile(&mut ui.tree, &mut ui.store, &ui.mount, &delta);
    flush_sample(&mut ui, None);
    aim(&mut ui, SeatId::PRIMARY, [1., 0.]);
    flush_sample(&mut ui, Some(("east", 0)));
}

#[test]
fn radial_unavailable_branches_retire_aim_in_the_same_publication() {
    for property in ["disabled: !original", "display: original ? .auto : .none"] {
        for owner in ["col", "radial_menu &dial", "row &east"] {
            let source = WHEEL.replace(r#"original ? "east" : "other""#, r#""east""#);
            let source = if owner == "col" {
                source.replace("col {", &format!("col({property}) {{"))
            } else {
                source.replace(&format!("{owner}("), &format!("{owner}({property}, "))
            };
            let mut ui = Ui::new(&source);
            aim(&mut ui, SeatId::PRIMARY, [1., 0.]);
            flush_sample(&mut ui, Some(("east", 0)));
            ui.set("one", false);
            flush_sample(&mut ui, None);
            ui.set("one", true);
            flush_sample(&mut ui, None);
            assert!(
                !ui.tree
                    .pseudo_state(ui.node("east"))
                    .contains(PseudoState::SELECTED),
                "{owner}: {property}"
            );
        }
    }
}

#[test]
fn radial_focus_trap_temporarily_suspends_projection() {
    let mut ui = Ui::new(WHEEL);
    aim(&mut ui, SeatId::PRIMARY, [1., 0.]);
    flush_sample(&mut ui, Some(("east", 0)));
    let modal = ui.node("before");
    ui.tree.set_focus_scope(
        modal,
        Some(FocusScope {
            trap: true,
            ..Default::default()
        }),
    );
    assert!(ui.tree.set_focus_in(ui.root(), modal));
    assert!(
        !ui.tree
            .can_interact_in(ui.root(), ui.node("east"), Interaction::Activate)
    );
    ui.pump(0);
    assert_sample(&ui, None);
    ui.tree.set_focus_scope(modal, None);
    ui.pump(0);
    assert_sample(&ui, Some(("east", 0)));
}

#[test]
fn radial_child_mount_reconciles_keys_on_its_interaction_surface() {
    use fret_data::runtime::{BundleMountOptions, FretBundle};

    let (mut base, mut tree, mut store, parent) = crate::common::mount(
        r#"@fret(1)
export component Main() { col { host_slot(key: "child") } }"#,
        "Main",
        fret_data::DataStore::new(),
    );
    let path = store.path("one");
    assert!(store.set(path, true.into()));
    let bundle = FretBundle::compile_single_module(WHEEL).unwrap();
    let mut child = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_tags(fret_base::CONTROL_TAGS)
                .with_extern_paths(&[path]),
        )
        .unwrap();
    tree.append_child(parent.host_slot("child").unwrap(), child.root())
        .unwrap();
    base.attach_bundle(&mut tree, &mut store, &child).unwrap();
    let dial = child.named_node("dial").unwrap();
    let surface = tree.interaction_root(dial);
    assert_ne!(child.presenting_surface(), surface);
    let id = base.control(dial).unwrap();
    base.aim_radial_menu(&mut tree, surface, SeatId::PRIMARY, id, [1., 0.], 0.1)
        .unwrap();
    let ports = bundle.entry_ports("Main").unwrap();
    let port = |name| {
        ports
            .iter()
            .find(|port| port.name == Some(name))
            .unwrap()
            .descriptor
            .port_id
    };
    base.flush_bundle(&mut tree, &mut store, &mut child)
        .unwrap();
    assert_eq!(child.output(port("aimed")), Some(&UiValue::from("east")));
    assert_eq!(child.output(port("position")), Some(&UiValue::I64(0)));
    assert!(store.set(path, false.into()));
    base.flush_bundle(&mut tree, &mut store, &mut child)
        .unwrap();
    assert_eq!(child.output(port("aimed")), Some(&UiValue::Null));
    assert_eq!(child.output(port("position")), Some(&UiValue::Null));
}

#[test]
fn radial_dedicated_seat_owns_both_outputs_and_active_descendant() {
    let mut tree = fret_core::UiTree::new();
    let mut store = fret_data::DataStore::new();
    let path = store.path("one");
    assert!(store.set(path, true.into()));
    let mut base = fret_base::BaseRuntime::default();
    let seat = SeatId(1);
    let source = WHEEL.replace("col {", "col @input_seat(.player_two) {");
    let mut mount = base
        .mount(
            &mut tree,
            &mut store,
            fret_data::parse_blueprint(&source).unwrap(),
            "Main",
            fret_data::patch::MountOptions {
                input_roles: vec![("player_two".into(), seat)],
                ..Default::default()
            },
        )
        .unwrap();
    let dial = mount.named_node("dial").unwrap();
    let id = base.control(dial).unwrap();
    let east = mount.named_node("east").unwrap();
    assert_eq!(
        base.aim_radial_stick(&mut tree, mount.root(), seat, id, [1., 0.]),
        Some(east)
    );
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(mount.named_output("aimed"), Some(&UiValue::from("east")));
    assert_eq!(mount.named_output("position"), Some(&UiValue::I64(0)));
    assert_eq!(
        tree.control_semantics(dial).unwrap().active_descendant,
        Some(east)
    );
    assert!(store.set(path, false.into()));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(mount.named_output("aimed"), Some(&UiValue::Null));
    assert_eq!(mount.named_output("position"), Some(&UiValue::Null));
}

#[test]
fn radial_reload_validates_existing_aim_when_adding_subscribers() {
    let source = WHEEL
        .lines()
        .filter(|line| !line.trim_start().starts_with("out "))
        .collect::<Vec<_>>()
        .join("\n");
    for trapped in [false, true] {
        let mut ui = Ui::new(&source);
        aim(&mut ui, SeatId::PRIMARY, [1., 0.]);
        assert!(
            ui.tree
                .pseudo_state(ui.node("east"))
                .contains(PseudoState::SELECTED)
        );
        if trapped {
            let modal = ui.node("before");
            ui.tree.set_focus_scope(
                modal,
                Some(FocusScope {
                    trap: true,
                    ..Default::default()
                }),
            );
            assert!(ui.tree.set_focus_in(ui.root(), modal));
        }
        reload(&mut ui, WHEEL);
        assert_sample(&ui, (!trapped).then_some(("east", 0)));
    }
}

#[test]
fn radial_reload_uses_the_node_key_for_a_null_item_key() {
    let source = WHEEL.replace(r#"original ? "east" : "other""#, "null");
    let mut ui = Ui::new(&source);
    aim(&mut ui, SeatId::PRIMARY, [1., 0.]);
    flush_sample(&mut ui, Some(("east", 0)));
    reload(&mut ui, &source.replace("deadzone: 12", "deadzone: 13"));
    assert_sample(&ui, Some(("east", 0)));
}

#[test]
fn radial_reload_projects_candidate_item_order_and_rejects_replacements() {
    let mut ui = Ui::new(WHEEL);
    aim(&mut ui, SeatId::PRIMARY, [1., 0.]);
    flush_sample(&mut ui, Some(("east", 0)));
    let mut lines = WHEEL.lines().collect::<Vec<_>>();
    let east = lines
        .iter()
        .position(|line| line.contains("row &east"))
        .unwrap();
    lines.swap(east, east + 1);
    let reordered = lines.join("\n");
    reload(&mut ui, &reordered);
    assert_sample(&ui, Some(("east", 1)));
    flush_sample(&mut ui, Some(("east", 1)));
    reload(&mut ui, &reordered.replace("original ?", "!original ?"));
    assert_sample(&ui, None);
    reload(&mut ui, WHEEL);
    assert_sample(&ui, None);
    aim(&mut ui, SeatId::PRIMARY, [1., 0.]);
    flush_sample(&mut ui, Some(("east", 0)));
    reload(&mut ui, &WHEEL.replace("&east(", "&replacement("));
    assert_sample(&ui, None);
    flush_sample(&mut ui, None);
}

#[test]
fn radial_sector_switches_reuse_cached_text_handles_without_allocating() {
    let mut source = WHEEL.to_owned();
    let extra = (4..24)
        .map(|index| {
            format!(r#"row(item_key: "long-action-identifier-for-sector-{index}") @wire(headless::RadialMenu::Item) as part item"#)
        })
        .collect::<Vec<_>>()
        .join("\n");
    source.insert_str(source.rfind("        }").unwrap(), &extra);
    let mut ui = Ui::new(&source);
    let root = ui.root();
    let id = ui.base.control(ui.node("dial")).unwrap();
    let mut cycle = || {
        for direction in [[-1., 0.], [0., -1.]] {
            ui.base
                .aim_radial_menu(&mut ui.tree, root, SeatId::PRIMARY, id, direction, 0.1)
                .unwrap();
            ui.base
                .flush(&mut ui.tree, &mut ui.store, &mut ui.mount)
                .unwrap();
        }
    };
    for _ in 0..4 {
        cycle();
    }
    let allocations = allocation_counter::measure(|| {
        for _ in 0..32 {
            cycle();
        }
    });
    assert_eq!(allocations.bytes_total, 0, "{allocations:?}");
    assert_sample(&ui, Some(("long-action-identifier-for-sector-18", 18)));
}
