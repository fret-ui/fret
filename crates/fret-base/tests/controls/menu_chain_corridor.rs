use std::{sync::Arc, time::Duration};

use fret_base::{BaseRuntime, ControlEvent, ControlInput};
use fret_core::{
    ChangeSource, DispatchOptions, Modifiers, NodeId, PointerId, PseudoState, SeatId, UiTree,
    WakeDemand,
    behaviors::{Animation, PlacementSide, PlacementTarget},
    input::{PointerPhase, ScrollPhase},
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::{DataStore, parse_blueprint, runtime::MountedBundle};

const SOURCE: &str = r#"
@fret(1)
export component MenuChain() {
    col(w: 400px, h: 160px) {
        menu &first(key: "first", h: 24px) {
            row &first_trigger(
                key: "first_trigger",
                w: 72px,
                h: 24px,
                a11y_label: "File",
            ) @wire(headless::Menu::Trigger) as export part trigger
            col &first_panel(key: "first_panel", w: 72px, h: 48px) @wire(headless::Menu::Content) as export part content {
                menu &second(key: "second") @wire(headless::Menu::Entry) as export part entry {
                    row &second_trigger(
                        key: "second_trigger",
                        w: 72px,
                        h: 24px,
                        a11y_label: "Recent",
                    ) @wire(headless::Menu::Trigger) as export part trigger
                    col &second_panel(key: "second_panel", w: 72px, h: 48px) @wire(headless::Menu::Content) as export part content {
                        menu &third(key: "third") @wire(headless::Menu::Entry) as export part entry {
                            row &third_trigger(
                                key: "third_trigger",
                                w: 72px,
                                h: 24px,
                                a11y_label: "Projects",
                            ) @wire(headless::Menu::Trigger) as export part trigger
                            row &third_panel(key: "third_panel", w: 72px, h: 48px) @wire(headless::Menu::Content) as export part content {
                                menu_item &leaf(
                                    key: "leaf",
                                    w: 72px,
                                    h: 24px,
                                    a11y_label: "Open",
                                ) @wire(headless::Menu::Entry) as export part entry
                            }
                        }
                    }
                }
            }
        }
        scroll_view &scroller(key: "scroller", w: 400px, h: 136px, axis: .y, focusable: false) {
            row &scroll_content(key: "scroll_content", w: 400px, h: 360px)
        }
    }
}
"#;

struct MenuChain {
    tree: UiTree,
    controls: BaseRuntime,
    store: DataStore,
    mount: MountedBundle,
}

impl MenuChain {
    fn open() -> Self {
        Self::open_source(SOURCE)
    }

    fn open_source(source: &str) -> Self {
        let mut tree = UiTree::new();
        let mut controls = BaseRuntime::default();
        let mut store = DataStore::new();
        let mount = controls
            .mount(
                &mut tree,
                &mut store,
                parse_blueprint(source).unwrap(),
                "MenuChain",
                Default::default(),
            )
            .unwrap();
        let mut chain = Self {
            tree,
            controls,
            store,
            mount,
        };
        chain.layout();
        for trigger in ["first_trigger", "second_trigger", "third_trigger"] {
            chain.activate(trigger);
            chain.layout();
        }
        assert!(
            chain
                .panels()
                .iter()
                .all(|&panel| chain.tree.layers().contains(panel))
        );
        chain
    }

    fn node(&self, key: &str) -> NodeId {
        self.mount
            .live_nodes()
            .find(|&node| {
                crate::fixture::matches_key(&self.tree, &self.store, &self.mount, node, key)
            })
            .unwrap_or_else(|| panic!("missing {key}"))
    }

    fn panels(&self) -> [NodeId; 3] {
        ["first_panel", "second_panel", "third_panel"].map(|key| self.node(key))
    }

    fn layout(&mut self) {
        self.controls
            .flush(&mut self.tree, &mut self.store, &mut self.mount)
            .unwrap();
        self.tree
            .layout(LayoutPass::new(ViewportMetrics::new([400.0, 160.0])));
        self.controls.sync_layout(&mut self.tree);
    }

    fn activate(&mut self, key: &str) {
        let target = self.node(key);
        let _ = self.controls.handle(
            &mut self.tree,
            &mut self.store,
            self.mount.root(),
            ControlInput::new(
                target,
                ChangeSource::Keyboard,
                SeatId::PRIMARY,
                ControlEvent::Activate,
            ),
        );
    }
}

#[test]
fn submenu_safe_corridor_tracks_flipped_geometry_and_parks_after_stall() {
    for authored in [None, Some(true), Some(false)] {
        let source = authored.map_or_else(
            || SOURCE.to_owned(),
            |enabled| {
                SOURCE.replace(
                    r#"menu &second(key: "second")"#,
                    &format!(r#"menu &second(key: "second", safe_corridor: {enabled})"#),
                )
            },
        );
        let mut chain = MenuChain::open_source(&source);
        let surface = chain.mount.root();
        let [first, second, third] = chain.panels();
        let mut third_layer = chain
            .tree
            .surface_layers(surface)
            .find(|layer| layer.root == third)
            .unwrap();
        third_layer.placement.as_mut().unwrap().side = PlacementSide::Left;
        chain.tree.update_open_layer(surface, third_layer).unwrap();
        let mut first_layer = chain
            .tree
            .surface_layers(surface)
            .find(|l| l.root == first)
            .unwrap();
        first_layer.placement_target = Some(PlacementTarget::Point([320.0, 32.0]));
        chain.tree.update_open_layer(surface, first_layer).unwrap();
        let mut second_layer = chain
            .tree
            .surface_layers(surface)
            .find(|l| l.root == second)
            .unwrap();
        second_layer.placement.as_mut().unwrap().gap = 28.0;
        chain.tree.update_open_layer(surface, second_layer).unwrap();
        chain
            .tree
            .set_safe_corridor_stall(Duration::from_millis(100));
        chain.layout();
        assert_eq!(
            chain.tree.layer_placement(second).unwrap().side,
            PlacementSide::Left
        );
        let trigger = chain.node("second_trigger");
        let anchor = chain.tree.visual_bounds(trigger).unwrap();
        let panel = chain.tree.visual_bounds(second).unwrap();
        let from = [anchor.x + 1.0, anchor.y + 12.0];
        let gap = [from[0].midpoint(panel.x + panel.width), from[1] + 3.0];
        let scroll_content = chain.node("scroll_content");
        let filter = |node, _| node != scroll_content;
        let cursor = |chain: &mut MenuChain, point| {
            chain.controls.dispatch(
                &mut chain.tree,
                &mut chain.store,
                surface,
                PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, point),
                DispatchOptions::default().with_hit_filter(&filter),
            )
        };
        assert_eq!(cursor(&mut chain, from).target, Some(trigger));
        let crossing = cursor(&mut chain, gap);
        let enabled = authored.unwrap_or(true);
        assert_eq!(
            crossing.target == Some(trigger),
            enabled,
            "{authored:?} {anchor:?} -> {panel:?}, {gap:?}: {:?}",
            crossing.target
        );
        if enabled {
            assert!(matches!(
                chain.tree.surface_wake_demand(surface, 0).demand(),
                WakeDemand::OneShotDeadline { .. }
            ));
        }
        chain.controls.advance(
            &mut chain.tree,
            &mut chain.store,
            1,
            Duration::from_millis(110),
        );
        assert_eq!(chain.tree.safe_corridor_wake(surface, 110_000_000), None);
        assert_eq!(
            chain
                .tree
                .surface_wake_demand(surface, 110_000_000)
                .demand(),
            WakeDemand::Parked
        );
    }
}

#[test]
fn portal_safe_corridor_changes_apply_to_an_open_submenu() {
    let source = SOURCE
        .replace("@fret(1)", "@fret(1)\nextern readonly corridor: Bool")
        .replace(
            "col(w: 400px, h: 160px) {",
            "col &host(w: 400px, h: 160px) @portal_host(space: .local, clip: .surface, modal: .surface) {",
        )
        .replace(
            r#"col &second_panel(key: "second_panel", w: 72px, h: 48px) @wire(headless::Menu::Content) as export part content {"#,
            r#"col &second_panel(key: "second_panel", w: 72px, h: 48px, safe_corridor: corridor)
                @wire(headless::Menu::Content) as export part content @portal(to: &host)
                @anchor_to(&second_trigger, placement: .end_top, collision: .flip_shift) {"#,
        );
    let mut chain = MenuChain::open_source(&source);
    let second = chain.panels()[1];
    let opening = chain.tree.opening_id(second).unwrap();
    let path = chain.store.path("corridor");
    for enabled in [false, true, false] {
        assert!(chain.store.set(path, enabled.into()));
        chain.layout();
        assert_eq!(chain.tree.opening_id(second), Some(opening));
        assert_eq!(
            chain
                .tree
                .presentation_layer(opening)
                .unwrap()
                .safe_corridor,
            enabled
        );
    }
}

#[test]
fn selecting_a_leaf_plays_each_exit_while_unmount_terminates_them() {
    for unmount in [false, true] {
        let mut chain = MenuChain::open();
        let [first, second, third] = chain.panels();
        for (panel, duration) in [(first, 0.25), (second, 0.5), (third, 1.0)] {
            chain.tree.set_exit_animation(
                panel,
                Some(Arc::new(
                    Animation::default().with(|animation| animation.duration = duration),
                )),
            );
        }
        chain.activate("leaf");
        chain.layout();
        for panel in [first, second, third] {
            assert!(chain.tree.layers().contains(panel));
            assert!(
                chain
                    .tree
                    .pseudo_state(panel)
                    .contains(PseudoState::EXITING)
            );
        }
        if unmount {
            chain
                .controls
                .unmount(&mut chain.tree, &mut chain.store, &mut chain.mount);
        } else {
            for (dt, presented) in [
                (0.3, [false, true, true]),
                (0.3, [false, false, true]),
                (0.5, [false; 3]),
            ] {
                let _ = chain.tree.tick_animations(dt);
                chain.layout();
                assert_eq!(
                    [first, second, third].map(|panel| chain.tree.layers().contains(panel)),
                    presented
                );
            }
        }
        for panel in [first, second, third] {
            assert!(!chain.tree.layers().contains(panel));
            assert!(!chain.tree.animation_running(panel));
        }
    }
}

#[test]
fn wheel_in_middle_submenu_gap_preserves_the_open_chain() {
    assert_wheel_stays_in_menu_chain(PlacementSide::Right);
    assert_wheel_stays_in_menu_chain(PlacementSide::Left);
}

fn assert_wheel_stays_in_menu_chain(expected_side: PlacementSide) {
    let mut chain = MenuChain::open();
    let surface = chain.mount.root();
    let panels = chain.panels();
    if expected_side == PlacementSide::Left {
        let mut first = chain
            .tree
            .surface_layers(surface)
            .find(|layer| layer.root == panels[0])
            .unwrap();
        first.placement_target = Some(PlacementTarget::Point([320.0, 32.0]));
        assert!(chain.tree.update_open_layer(surface, first).unwrap());
        let mut third = chain
            .tree
            .surface_layers(surface)
            .find(|layer| layer.root == panels[2])
            .unwrap();
        third.placement.as_mut().unwrap().side = PlacementSide::Left;
        assert!(chain.tree.update_open_layer(surface, third).unwrap());
    }
    let mut middle = chain
        .tree
        .surface_layers(surface)
        .find(|layer| layer.root == panels[1])
        .unwrap();
    let placement = middle.placement.as_mut().unwrap();
    placement.side = PlacementSide::Right;
    placement.gap = 28.0;
    middle.dismiss_on_wheel = true;
    assert!(chain.tree.update_open_layer(surface, middle).unwrap());
    chain.layout();
    assert_eq!(
        chain.tree.layer_placement(panels[1]).unwrap().side,
        expected_side
    );

    let trigger = chain.node("second_trigger");
    let trigger_bounds = chain.tree.visual_bounds(trigger).unwrap();
    let panel_bounds = chain.tree.visual_bounds(panels[1]).unwrap();
    let (anchor_x, panel_x) = if expected_side == PlacementSide::Left {
        (trigger_bounds.x + 1.0, panel_bounds.x + panel_bounds.width)
    } else {
        (
            trigger_bounds.x + trigger_bounds.width - 1.0,
            panel_bounds.x,
        )
    };
    let aim = [anchor_x, trigger_bounds.y + 12.0];
    let gap = [anchor_x.midpoint(panel_x), aim[1]];
    assert_eq!(chain.tree.hit_test(surface, gap), None);
    let scroller = chain.node("scroller");
    let scroll_content = chain.node("scroll_content");
    let filter = |node, _| node != scroll_content;
    let options = DispatchOptions::default().with_hit_filter(&filter);
    for (phase, point, target) in [
        (PointerPhase::Move([0.0; 2]), aim, Some(trigger)),
        (PointerPhase::Move([0.0; 2]), gap, Some(trigger)),
        (
            PointerPhase::Wheel([0.0, 28.0], Modifiers::default()),
            gap,
            None,
        ),
        (
            PointerPhase::TrackpadScroll([0.0; 2], Modifiers::default(), ScrollPhase::Started),
            gap,
            None,
        ),
        (
            PointerPhase::TrackpadScroll([0.0, 16.0], Modifiers::default(), ScrollPhase::Moved),
            gap,
            None,
        ),
        (
            PointerPhase::TrackpadScroll([0.0; 2], Modifiers::default(), ScrollPhase::Ended),
            gap,
            None,
        ),
    ] {
        let response = chain.controls.dispatch(
            &mut chain.tree,
            &mut chain.store,
            surface,
            phase.at(PointerId::Mouse, point),
            options,
        );
        assert!(response.consumed);
        assert_eq!(response.target, target);
        assert_eq!(chain.tree.scroll_offset(scroller), [0.0; 2]);
    }
    chain.layout();
    assert!(chain.tree.pointer_hovers(PointerId::Mouse, trigger));
    assert!(
        panels
            .iter()
            .all(|&panel| chain.tree.layers().contains(panel))
    );
}
