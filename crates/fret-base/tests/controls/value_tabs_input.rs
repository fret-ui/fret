use crate::fixture::find_by_key;

use fret_base::BaseRuntime;
use fret_core::{
    InputDeviceId, InputEvent, InputRoutePolicy, InputRoutingVerdict, KeyCode, KeyStroke,
    NavDirection, PointerButton, PointerId, UiAction, UiTree,
    input::{DispatchOptions, InputOrigin, PointerDispatchOptions, PointerPhase, ShortcutPlatform},
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::{DataStore, parse_blueprint};

const TABS: &str = r#"
@fret(1)
action close(String) = "close"
component ClosableTabs() wraps headless::Tabs {
    event close(key: String)
    tabs &tabs(default_value: "first") {
        row @wire(headless::Tabs::Strip) as export part strip {
            row &first(key: "first", item_key: "first", closable: true, w: 80px, h: 30px) @wire(headless::Tabs::Tab) as export part tab
            row &second(
                key: "second",
                item_key: "second",
                closable: true,
                w: 80px,
                h: 30px,
                tab_index: -1,
            ) @wire(headless::Tabs::Tab) as export part tab
        }
    }
}
export component Main() {
    ClosableTabs &tabs {
        on close(key: closed) => emit close(closed)
    }
}
"#;

#[test]
fn split_dispatch_keeps_middle_tab_presses_for_each_physical_mouse() {
    let mut base = BaseRuntime::default();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(TABS).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let surface = mount.root();
    tree.layout(LayoutPass::new(ViewportMetrics::new([320.0, 120.0])));
    let [first, second] = ["first", "second"].map(|key| {
        let node = find_by_key(&tree, &store, &mount, surface, key).unwrap();
        let rect = tree.visual_bounds(node).unwrap();
        [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0]
    });
    let pointer = PointerId::Mouse;
    let press = PointerPhase::Down(PointerButton::Middle);
    let release = PointerPhase::Up(PointerButton::Middle);
    let first_device = InputDeviceId(17);
    let second_device = InputDeviceId(23);
    for (device, event) in [
        (first_device, press.at(pointer, first)),
        (second_device, press.at(pointer, second)),
        (first_device, release.at(pointer, first)),
        (second_device, release.at(pointer, second)),
        (first_device, press.at(pointer, first)),
        (second_device, press.at(pointer, second)),
        (second_device, InputEvent::PointerCancel { id: pointer }),
        (first_device, release.at(pointer, first)),
    ] {
        let before = base.capture_input_for_device(&tree, &event, InputOrigin::Real, device);
        let mut response = tree.dispatch_with_pointer_options(
            surface,
            event.clone(),
            Default::default(),
            PointerDispatchOptions::default().with(|options| options.device = Some(device)),
        );
        base.route_host_input(
            &mut tree,
            &mut store,
            surface,
            &event,
            before,
            &mut response,
        );
    }
    let closed: Vec<_> = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_actions()
        .filter_map(|action| match action {
            UiAction::Trigger { payload, .. } => payload,
            _ => None,
        })
        .collect();
    assert_eq!(
        closed
            .iter()
            .map(|value| value.as_str())
            .collect::<Vec<_>>(),
        [Some("first"), Some("second"), Some("first")]
    );
}

#[test]
fn tabs_navigation_does_not_retry_with_programmatic_focus() {
    let mut base = BaseRuntime::default();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(TABS).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let surface = mount.root();
    let first = find_by_key(&tree, &store, &mount, surface, "first").unwrap();
    assert!(tree.set_focus_in(surface, first));
    assert!(
        base.dispatch(
            &mut tree,
            &mut store,
            surface,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Arrow(NavDirection::Right), Default::default()),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    assert_eq!(tree.focused(), Some(first));
}

#[test]
fn tabs_middle_close_requires_accepted_hits_and_stays_within_slop() {
    let mut base = BaseRuntime::default();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(TABS).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let surface = mount.root();
    tree.layout(LayoutPass::new(ViewportMetrics::new([320.0, 120.0])));
    let header = find_by_key(&tree, &store, &mount, surface, "first").unwrap();
    let rect = tree.visual_bounds(header).unwrap();
    let point = [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0];
    let pointer = PointerId::Mouse;
    let slop = tree.gesture_slop(pointer) + 1.0;
    let moved = [point[0] + slop, point[1]];
    let down = PointerPhase::Down(PointerButton::Middle).at(pointer, point);
    let up = PointerPhase::Up(PointerButton::Middle).at(pointer, point);
    let filter = |node, _| node != header;
    for (down_filtered, up_filtered) in [(true, false), (false, true)] {
        for (event, filtered) in [(down.clone(), down_filtered), (up.clone(), up_filtered)] {
            base.dispatch(&mut tree, &mut store, surface, event, {
                let mut options = DispatchOptions::default();
                options.hit_filter = filtered.then_some(&filter);
                options
            });
        }
        assert!(
            store
                .publish_frame(&mut tree, [])
                .unwrap()
                .actions()
                .is_empty()
        );
    }
    for event in [
        down.clone(),
        PointerPhase::Move([slop, 0.0]).at(pointer, moved),
        PointerPhase::Move([-slop, 0.0]).at(pointer, point),
        up.clone(),
        down.clone(),
        PointerPhase::Up(PointerButton::Middle).at(pointer, moved),
    ] {
        base.dispatch(&mut tree, &mut store, surface, event, Default::default());
    }
    assert!(
        store
            .publish_frame(&mut tree, [])
            .unwrap()
            .actions()
            .is_empty()
    );

    assert!(tree.set_focus_in(surface, header));
    let primary_w = InputEvent::KeyDown {
        stroke: KeyStroke::logical(
            KeyCode::Character("w".into()),
            ShortcutPlatform::Control.primary_modifiers(),
        ),
        repeat: false,
    };
    tree.set_shortcut_platform(ShortcutPlatform::Control);
    let press = base.dispatch(
        &mut tree,
        &mut store,
        surface,
        down.clone(),
        Default::default(),
    );
    assert_eq!(press.verdict, InputRoutingVerdict::ControlDefault);
    assert!(
        tree.set_active_stack_scope(header, Some(InputRoutePolicy::EngineOnly))
            .is_some()
    );
    for event in [up.clone(), primary_w.clone()] {
        let pass = base.dispatch(&mut tree, &mut store, surface, event, Default::default());
        assert_eq!(pass.verdict, InputRoutingVerdict::PassToEngine);
        assert!(!pass.consumed);
    }
    tree.set_active_stack_scope(header, None);
    let release = base.dispatch(
        &mut tree,
        &mut store,
        surface,
        up.clone(),
        Default::default(),
    );
    assert!(!release.consumed);
    assert!(
        store
            .publish_frame(&mut tree, [])
            .unwrap()
            .actions()
            .is_empty()
    );

    assert!(
        base.dispatch(
            &mut tree,
            &mut store,
            surface,
            primary_w,
            Default::default()
        )
        .consumed
    );
    assert!(matches!(
        store.publish_frame(&mut tree, []).unwrap().into_actions().collect::<Vec<_>>().as_slice(),
        [UiAction::Trigger { payload: Some(value), .. }] if value.as_str() == Some("first")
    ));
    for event in [down, up] {
        base.dispatch(&mut tree, &mut store, surface, event, Default::default());
    }
    assert!(matches!(
        store.publish_frame(&mut tree, []).unwrap().into_actions().collect::<Vec<_>>().as_slice(),
        [UiAction::Trigger { payload: Some(value), .. }] if value.as_str() == Some("first")
    ));
}

const MIDDLE_CLICK_TABS: &str = r#"
@fret(1)
extern show_first: Bool = "show_first"
extern group_disabled: Bool = "group_disabled"
action close(String) = "close"
component MiddleClickTabs() wraps headless::Tabs {
    event close(key: String)
    tabs &tabs(key: "tabs", default_value: "first", disabled: group_disabled) {
        col {
            row @wire(headless::Tabs::Strip) as export part strip {
                if show_first {
                    row &first(key: "first", item_key: "first", closable: true, w: 80px, h: 30px) @wire(headless::Tabs::Tab) as export part tab {
                        text("First", key: "first-label", hit: .opaque, w: 60px, h: 24px)
                    }
                }
                row &second(key: "second", item_key: "second", closable: true, w: 80px, h: 30px) @wire(headless::Tabs::Tab) as export part tab {
                    text("Second", key: "second-label", w: 60px, h: 24px)
                }
                row &pinned(key: "pinned", item_key: "pinned", closable: false, w: 80px, h: 30px) @wire(headless::Tabs::Tab) as export part tab {
                    text("Pinned", key: "pinned-label", w: 60px, h: 24px)
                }
                row &disabled_tab(key: "disabled", item_key: "disabled", closable: true, disabled: true, w: 80px, h: 30px) @wire(headless::Tabs::Tab) as export part tab {
                    text("Disabled", key: "disabled-label", w: 60px, h: 24px)
                }
            }
            row &panel_first(key: "panel-first", item_key: "first", w: 320px, h: 60px) @wire(headless::Tabs::Panel) as export part panel {
                text("Panel body", key: "panel-body", hit: .opaque, w: 200px, h: 40px)
            }
            row &panel_second(key: "panel-second", item_key: "second", w: 320px, h: 60px) @wire(headless::Tabs::Panel) as export part panel {
                text("Second body", key: "panel-second-body", w: 200px, h: 40px)
            }
        }
    }
}
export component Main() {
    col {
        MiddleClickTabs {
            on close(key: closed) => emit close(closed)
        }
        row(key: "outside", w: 100px, h: 30px)
    }
}
"#;

fn mount_middle_click_tabs() -> (
    BaseRuntime,
    UiTree,
    DataStore,
    fret_data::runtime::MountedBundle,
) {
    let mut base = BaseRuntime::default();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let show_first = store.path("show_first");
    let group_disabled = store.path("group_disabled");
    assert!(store.set(show_first, true.into()));
    assert!(store.set(group_disabled, false.into()));
    let mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(MIDDLE_CLICK_TABS).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 200.0])));
    (base, tree, store, mount)
}

fn node_center(
    tree: &UiTree,
    store: &DataStore,
    mount: &fret_data::runtime::MountedBundle,
    key: &str,
) -> [f32; 2] {
    let node = find_by_key(tree, store, mount, mount.root(), key).unwrap();
    let rect = tree.visual_bounds(node).unwrap();
    [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0]
}

fn closed_keys(store: &mut DataStore, tree: &mut UiTree) -> Vec<String> {
    store
        .publish_frame(tree, [])
        .unwrap()
        .into_actions()
        .filter_map(|action| match action {
            UiAction::Trigger {
                payload: Some(value),
                ..
            } => value.as_str().map(str::to_owned),
            _ => None,
        })
        .collect()
}

#[test]
fn tabs_middle_click_closes_via_child_node_preserves_fallback_and_ignores_panel() {
    let (mut base, mut tree, mut store, mut mount) = mount_middle_click_tabs();
    let surface = mount.root();
    let pointer = PointerId::Mouse;

    // Clicking inside the active panel must not match any tab header.
    let panel_pt = node_center(&tree, &store, &mount, "panel-body");
    assert_eq!(
        tree.hit_test(surface, panel_pt),
        find_by_key(&tree, &store, &mount, surface, "panel-body")
    );
    base.dispatch(
        &mut tree,
        &mut store,
        surface,
        PointerPhase::Down(PointerButton::Middle).at(pointer, panel_pt),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        surface,
        PointerPhase::Up(PointerButton::Middle).at(pointer, panel_pt),
        Default::default(),
    );
    assert!(closed_keys(&mut store, &mut tree).is_empty());

    // Middle-clicking an opaque child label inside a closable header (with no CLOSE button)
    // resolves to the owning tab, emits close("first"), and falls back cleanly on removal.
    let label_pt = node_center(&tree, &store, &mount, "first-label");
    assert_eq!(
        tree.hit_test(surface, label_pt),
        find_by_key(&tree, &store, &mount, surface, "first-label")
    );
    base.dispatch(
        &mut tree,
        &mut store,
        surface,
        PointerPhase::Down(PointerButton::Middle).at(pointer, label_pt),
        Default::default(),
    );
    let release = base.dispatch(
        &mut tree,
        &mut store,
        surface,
        PointerPhase::Up(PointerButton::Middle).at(pointer, label_pt),
        Default::default(),
    );
    assert!(release.consumed);
    assert_eq!(closed_keys(&mut store, &mut tree), ["first"]);

    let show_first = store.path("show_first");
    assert!(store.set(show_first, false.into()));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    let tabs = base
        .control(find_by_key(&tree, &store, &mount, surface, "tabs").unwrap())
        .unwrap();
    assert_eq!(
        base.state(tabs).unwrap().accepted_value().as_str(),
        Some("second")
    );
}

#[test]
fn tabs_middle_click_release_on_different_tab_or_outside_cancels() {
    let (mut base, mut tree, mut store, mount) = mount_middle_click_tabs();
    let surface = mount.root();
    let pointer = PointerId::Mouse;
    let first_pt = node_center(&tree, &store, &mount, "first");
    let second_pt = node_center(&tree, &store, &mount, "second");
    let outside_pt = node_center(&tree, &store, &mount, "outside");

    for release_pt in [second_pt, outside_pt] {
        base.dispatch(
            &mut tree,
            &mut store,
            surface,
            PointerPhase::Down(PointerButton::Middle).at(pointer, first_pt),
            Default::default(),
        );
        let release = base.dispatch(
            &mut tree,
            &mut store,
            surface,
            PointerPhase::Up(PointerButton::Middle).at(pointer, release_pt),
            Default::default(),
        );
        assert!(!release.consumed);
        assert!(closed_keys(&mut store, &mut tree).is_empty());
    }
}

#[test]
fn tabs_middle_click_ignores_non_closable_disabled_tab_and_disabled_group() {
    let (mut base, mut tree, mut store, mut mount) = mount_middle_click_tabs();
    let surface = mount.root();
    let pointer = PointerId::Mouse;

    for target in ["pinned-label", "disabled-label"] {
        let pt = node_center(&tree, &store, &mount, target);
        base.dispatch(
            &mut tree,
            &mut store,
            surface,
            PointerPhase::Down(PointerButton::Middle).at(pointer, pt),
            Default::default(),
        );
        let release = base.dispatch(
            &mut tree,
            &mut store,
            surface,
            PointerPhase::Up(PointerButton::Middle).at(pointer, pt),
            Default::default(),
        );
        assert!(!release.consumed, "{target} should not close");
        assert!(closed_keys(&mut store, &mut tree).is_empty());
    }

    let group_disabled = store.path("group_disabled");
    assert!(store.set(group_disabled, true.into()));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    let pt = node_center(&tree, &store, &mount, "second");
    base.dispatch(
        &mut tree,
        &mut store,
        surface,
        PointerPhase::Down(PointerButton::Middle).at(pointer, pt),
        Default::default(),
    );
    let release = base.dispatch(
        &mut tree,
        &mut store,
        surface,
        PointerPhase::Up(PointerButton::Middle).at(pointer, pt),
        Default::default(),
    );
    assert!(!release.consumed);
    assert!(closed_keys(&mut store, &mut tree).is_empty());
}

#[test]
fn tabs_middle_click_cancels_on_pointer_cancel_window_blur_and_touch_emulation() {
    let (mut base, mut tree, mut store, mount) = mount_middle_click_tabs();
    let surface = mount.root();
    let pointer = PointerId::Mouse;
    let pt = node_center(&tree, &store, &mount, "second");
    let down = PointerPhase::Down(PointerButton::Middle).at(pointer, pt);
    let up = PointerPhase::Up(PointerButton::Middle).at(pointer, pt);

    // PointerCancel between down and up cancels cleanly.
    base.dispatch(
        &mut tree,
        &mut store,
        surface,
        down.clone(),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        surface,
        InputEvent::PointerCancel { id: pointer },
        Default::default(),
    );
    let release = base.dispatch(
        &mut tree,
        &mut store,
        surface,
        up.clone(),
        Default::default(),
    );
    assert!(!release.consumed);
    assert!(closed_keys(&mut store, &mut tree).is_empty());

    // WindowFocus(false) between down and up cancels cleanly.
    base.dispatch(
        &mut tree,
        &mut store,
        surface,
        down.clone(),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        surface,
        InputEvent::WindowFocus(false),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        surface,
        InputEvent::WindowFocus(true),
        Default::default(),
    );
    let release = base.dispatch(
        &mut tree,
        &mut store,
        surface,
        up.clone(),
        Default::default(),
    );
    assert!(!release.consumed);
    assert!(closed_keys(&mut store, &mut tree).is_empty());

    // Touch-emulated middle-click does not trigger tab close.
    for event in [down.clone(), up.clone()] {
        base.dispatch(
            &mut tree,
            &mut store,
            surface,
            event.with_origin(InputOrigin::TouchEmulated),
            Default::default(),
        );
    }
    assert!(closed_keys(&mut store, &mut tree).is_empty());

    // A fresh physical middle-click succeeds afterwards.
    base.dispatch(&mut tree, &mut store, surface, down, Default::default());
    let release = base.dispatch(&mut tree, &mut store, surface, up, Default::default());
    assert!(release.consumed);
    assert_eq!(closed_keys(&mut store, &mut tree), ["second"]);
}
