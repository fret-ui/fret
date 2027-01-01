use fret_base::{
    BackDisposition, CONTROL_TAGS, RestorePolicy, RouteBranches, RouteLimits, RouteOutlet,
};
use fret_core::{
    ActiveInputDevice, DraftRevision, FocusMode, InputEvent, LeaveGuard, NavigationEntryId,
    NavigationError, NavigationIntent, NavigationOutcome, NodeId, NodeKind, NodeStyle, SeatId,
    UiTree, UiValue, WakeDemand,
    behaviors::{Layer, LayerKind, OpenPresentation},
    layout::{LayoutPass, Length, Overflow, ViewportMetrics},
    text::TextEditConfig,
};
use fret_data::{
    DataStore, UiBlueprint,
    asset::{AssetProvider, AssetStatus},
};
use fret_game::stack::{ActivatableStack, CancelOutcome, InputRoutePolicy};
use fret_test::{FretTester, measure_allocations};
use std::{sync::Arc, time::Duration};

const P1: SeatId = SeatId::PRIMARY;
const P2: SeatId = SeatId(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Tab {
    Inventory,
    Map,
    Audio,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Grid,
    Detail,
    Map,
    Waypoint,
    Audio,
    Mixer,
}
type Menu = RouteBranches<Tab, Page>;

fn menu(seat: SeatId) -> Menu {
    let mut tabs = Menu::new(Tab::Inventory, Page::Grid);
    tabs.register_branch(Tab::Map, Page::Map).unwrap();
    tabs.register_branch(Tab::Audio, Page::Audio).unwrap();
    for tab in [Tab::Inventory, Tab::Map, Tab::Audio] {
        let mut host = tabs.branch_mut(&tab).unwrap();
        host.set_seat(seat);
        host.set_restore(RestorePolicy::default().focus_by_key().scroll("items"));
    }
    tabs
}

fn push(tabs: &mut Menu, tab: Tab, page: Page) {
    assert!(tabs.select_branch(&tab));
    let result = tabs
        .active_mut()
        .prepare_request(NavigationIntent::Push(page), size_of::<Page>())
        .finish();
    assert!(matches!(result, NavigationOutcome::Committed { .. }));
}

fn child(tree: &mut UiTree, parent: NodeId) -> NodeId {
    tree.spawn_child(
        parent,
        NodeKind::Box,
        NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
    )
    .unwrap()
}

struct SplitPause {
    tree: UiTree,
    hud: NodeId,
    pause: [NodeId; 2],
    stack: ActivatableStack,
    menus: [Menu; 2],
}

impl SplitPause {
    fn new() -> Self {
        let mut tree = UiTree::new();
        let hud = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut stack =
            ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_AND_UI).unwrap();
        let pause = [P1, P2].map(|seat| {
            let node = child(&mut tree, hud);
            stack
                .push_for_seat(&mut tree, seat, node, InputRoutePolicy::UI_ONLY)
                .unwrap();
            node
        });
        Self {
            tree,
            hud,
            pause,
            stack,
            menus: [menu(P1), menu(P2)],
        }
    }

    fn cancel(&mut self, seat: SeatId, expected: CancelOutcome) {
        let mut calls = 0;
        let response = self.tree.dispatch(
            self.hud,
            InputEvent::Cancel {
                seat,
                device: ActiveInputDevice::Gamepad,
            },
            Default::default(),
        );
        let (response, outcome) = self
            .stack
            .settle_cancel_response(
                &mut self.tree,
                response,
                |tree, attempt| {
                    assert!(tree.resolve_dismiss_attempt(attempt, true));
                },
                |tree, owner| {
                    assert_eq!(owner, seat);
                    calls += 1;
                    self.menus[owner.0 as usize]
                        .active_mut()
                        .try_back_disposition_on(tree)
                },
            )
            .unwrap();
        assert!(response.consumed);
        assert_eq!(outcome, expected);
        assert_eq!(
            calls,
            usize::from(!matches!(expected, CancelOutcome::Dismissed { .. }))
        );
    }
}

#[test]
fn cancel_visits_ime_editor_popup_route_and_pause_once_each() {
    let mut game = SplitPause::new();
    let pause = game.pause[0];
    push(&mut game.menus[0], Tab::Inventory, Page::Detail);
    push(&mut game.menus[1], Tab::Inventory, Page::Detail);
    push(&mut game.menus[1], Tab::Map, Page::Waypoint);
    push(&mut game.menus[1], Tab::Audio, Page::Mixer);
    let editor = game
        .tree
        .spawn_child(
            pause,
            NodeKind::Text("item".into()),
            NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
        )
        .unwrap();
    game.tree
        .set_text_input(editor, Some(TextEditConfig::default()));
    assert!(game.tree.set_focus_in(game.hud, editor));
    for event in [
        InputEvent::TextCommit(" edit".into()),
        InputEvent::ImePreedit {
            text: "draft".into(),
            selection_utf16: None,
        },
    ] {
        assert!(
            game.tree
                .dispatch(game.hud, event, Default::default())
                .consumed
        );
    }
    assert!(game.tree.marked_range_utf16(editor).is_some());
    game.cancel(P1, CancelOutcome::Dismissed { attempts: 0 });
    assert!(game.tree.marked_range_utf16(editor).is_none());
    assert!(
        game.tree
            .text_edit(editor)
            .unwrap()
            .draft()
            .contains("edit")
    );
    game.cancel(P1, CancelOutcome::Dismissed { attempts: 0 });
    game.tree.clear_focus_for_seat(P1);
    let popup = child(&mut game.tree, pause);
    game.tree
        .open_presentation(OpenPresentation::surface(
            game.hud,
            Layer::new(popup, LayerKind::Popover).with(|layer| {
                layer.anchor = Some(pause);
                layer.dismiss_on_escape = true;
                layer.managed_dismissal = true;
            }),
        ))
        .unwrap();
    assert!(game.tree.set_focus_in(game.hud, popup));
    game.cancel(P1, CancelOutcome::Dismissed { attempts: 1 });
    assert!(game.tree.layer_open_generation(popup).is_none());
    assert_eq!(game.menus[0].active().view().route(), &Page::Detail);
    game.cancel(P1, CancelOutcome::ChildRoute(BackDisposition::Handled));
    assert_eq!(game.menus[0].active().view().route(), &Page::Grid);
    assert_eq!(game.stack.active_node(), pause);
    game.cancel(P1, CancelOutcome::Popped(Some(pause)));
    assert_eq!(game.stack.active_node(), game.hud);
    assert_eq!(game.stack.active_node_for_seat(P2), game.pause[1]);
    for (tab, page, root) in [
        (Tab::Audio, Page::Mixer, Page::Audio),
        (Tab::Map, Page::Waypoint, Page::Map),
        (Tab::Inventory, Page::Detail, Page::Grid),
    ] {
        assert!(game.menus[1].select_branch(&tab));
        assert_eq!(game.menus[1].active().view().route(), &page);
        game.cancel(P2, CancelOutcome::ChildRoute(BackDisposition::Handled));
        assert_eq!(game.menus[1].active().view().route(), &root);
        assert_eq!(game.stack.active_node_for_seat(P2), game.pause[1]);
    }
}

#[test]
fn retired_seat_cannot_restore_or_confirm_for_reused_seat() {
    let mut game = SplitPause::new();
    let [first, pause] = game.pause;
    let root = game.hud;
    let tree = &mut game.tree;
    let list = child(tree, pause);
    tree.node_mut(list).unwrap().set_key("items").unwrap();
    tree.node_mut(list)
        .unwrap()
        .edit_style(|s| {
            s.width = Length::Px(100.);
            s.height = Length::Px(100.);
            s.overflow_y = Overflow::Scroll;
        })
        .unwrap();
    tree.node_mut(list)
        .unwrap()
        .set_scroll_content_extent([100., 400.])
        .unwrap();
    let item = child(tree, pause);
    tree.node_mut(item).unwrap().set_key("sword").unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([640., 480.])));
    assert!(tree.set_focus_for_seat(root, P2, item));
    assert!(tree.set_scroll_offset(list, [0., 60.]));
    let tabs = &mut game.menus[1];
    tabs.active_mut().capture_outgoing(tree, pause);
    // Prove the snapshot resolves before retirement, then queue it across slot reuse.
    tree.clear_focus_for_seat(P2);
    assert!(tree.set_scroll_offset(list, [0.; 2]));
    tabs.active_mut().queue_restore(tree, root, pause);
    assert!(tabs.active_mut().restore_after_layout(tree, root, pause));
    assert_eq!(tree.focused_for_seat(P2), Some(item));
    assert_eq!(tree.scroll_offset(list), [0., 60.]);
    push(tabs, Tab::Audio, Page::Mixer);
    tabs.active_mut()
        .update_guard(LeaveGuard::dirty("Discard mix?"), DraftRevision::new(1));
    game.cancel(
        P2,
        CancelOutcome::ChildRoute(BackDisposition::AwaitingConfirmation),
    );
    let tree = &mut game.tree;
    let tabs = &mut game.menus[1];
    let receipt = *tabs.active_mut().bind_pending(tree, root).unwrap();
    assert!(tabs.active().validate_confirmation(tree, true, true));
    tree.clear_focus_for_seat(P2);
    assert!(tree.set_scroll_offset(list, [0.; 2]));
    tabs.branch_mut(&Tab::Inventory)
        .unwrap()
        .queue_restore(tree, root, pause);
    let stamp = tree.seat_stamp(P2);
    tree.retire_input_seat(P2);
    game.stack.refresh(tree).unwrap();
    assert_eq!(game.stack.active_node_for_seat(P2), root);
    assert_eq!(game.stack.active_node(), first);
    game.stack
        .push_for_seat(tree, P2, pause, InputRoutePolicy::UI_ONLY)
        .unwrap();
    assert_ne!(tree.seat_stamp(P2), stamp);
    let mut retired = std::mem::replace(tabs, menu(P2));
    let mut inventory = retired.branch_mut(&Tab::Inventory).unwrap();
    assert!(!inventory.restore_after_layout(tree, root, pause));
    inventory.queue_restore(tree, root, pause);
    assert!(!inventory.restore_after_layout(tree, root, pause));
    assert_ne!(tree.focused_for_seat(P2), Some(item));
    assert_eq!(tree.scroll_offset(list), [0.; 2]);
    push(tabs, Tab::Audio, Page::Mixer);
    tabs.active_mut()
        .update_guard(LeaveGuard::dirty("Discard mix?"), DraftRevision::new(1));
    assert_eq!(
        tabs.active_mut().try_back_disposition_on(tree),
        BackDisposition::AwaitingConfirmation
    );
    let fresh = *tabs.active_mut().bind_pending(tree, root).unwrap();
    assert_ne!(fresh, receipt);
    for mut host in [retired.active_mut(), tabs.active_mut()] {
        assert!(matches!(
            host.confirm_with_receipt(tree, receipt, true, true)
                .finish(),
            NavigationOutcome::Rejected(NavigationError::StaleConfirmation)
        ));
        assert!(host.view().pending());
    }
    assert!(matches!(
        tabs.active_mut()
            .confirm_with_receipt(tree, fresh, true, true)
            .finish(),
        NavigationOutcome::Committed { .. }
    ));
}

const INVENTORY: &str = r##"@fret(1)
import { PauseMenuShell } from "@fret_ui/game"
export enum InventoryPage { Grid, Detail }
export struct Navigation {
    entry: u64
    route: InventoryPage
    can_back: Bool
}
extern readonly nav: Navigation = "pause.nav"
tokens InventoryTokens as bag {
    flight: Duration = 160ms
    item: Color = #ffbc50
}
export component Pause() {
    PauseMenuShell(title: "Inventory", dismiss_on_escape: !nav.can_back) {
        fill actions {
            for page in [nav] key page.entry {
                match page.route {
                    .Grid => {
                        grid(w: 240px, h: 96px, cols: [48px, 48px]) {
                            frame(key: "sword", w: 32px, h: 32px, bg: $bag.item)
                                @flip(key: "sword", duration: $bag.flight, curve: .linear)
                        }
                    }
                    .Detail => {
                        row(w: 240px, h: 96px, align_x: .end) {
                            frame(key: "detail", w: 96px, h: 96px, bg: $bag.item)
                                @flip(key: "sword", duration: $bag.flight, curve: .linear)
                        }
                    }
                }
            }
        }
    }
}
"##;

fn inventory_blueprint() -> UiBlueprint {
    let manifest = br#"[package]
name = "pause_test"
version = "1.0.0"
role = "app"
entry = "src/main.fret"
[dependencies]
"@fret_ui/game" = { path = "../game" }
"#;
    let mut files = vec![
        ("app/fret.toml".into(), manifest.to_vec()),
        ("app/src/main.fret".into(), INVENTORY.as_bytes().to_vec()),
    ];
    let mut provider = fret_ui_assets::BuiltinAssetProvider::new();
    let game = provider
        .manifest()
        .packages()
        .iter()
        .find(|pkg| pkg.package_id() == "@fret_ui/game")
        .unwrap();
    for asset in game.assets() {
        let path = asset.uri().strip_prefix("@fret_ui/game/").unwrap();
        let AssetStatus::Ready { bytes, .. } = provider.fetch(asset.uri()) else {
            panic!("missing {path}")
        };
        files.push((format!("game/{path}"), bytes.as_ref().to_vec()));
    }
    UiBlueprint::from_package_files_with_tags("app", files, CONTROL_TAGS).unwrap()
}

fn project(
    store: &mut DataStore,
    entry: NavigationEntryId,
    page: &Page,
) -> Result<(), fret_data::BlueprintError> {
    let route = match page {
        Page::Grid => 0,
        Page::Detail => 1,
        _ => panic!("wrong tab"),
    };
    let path = store.path("pause.nav");
    assert!(
        store.try_set(
            path,
            UiValue::Object(Arc::new(
                [
                    ("entry".into(), UiValue::U64(entry.raw())),
                    ("route".into(), UiValue::U64(route)),
                    ("can_back".into(), UiValue::Bool(route != 0)),
                ]
                .into()
            ))
        )?
    );
    Ok(())
}

#[test]
fn inventory_hero_handoff_parks_and_pause_shell_only_dismisses_at_root() {
    let blueprint = inventory_blueprint();
    for reduced in [false, true] {
        let mut tabs = menu(P1);
        let mut host = tabs.active_mut();
        let mut store = DataStore::new();
        project(&mut store, host.view().entry(), host.view().route()).unwrap();
        let mut ui = FretTester::mount_with_store(
            blueprint.clone(),
            "Pause",
            (640., 480.),
            CONTROL_TAGS,
            store,
        )
        .unwrap();
        ui.tree.set_reduced_motion(reduced);
        ui.pump_until_settled().unwrap();
        let root = ui.root();
        let pause = ui.tree.find_unique_by_key(root, "game-pause").unwrap();
        let mut stack =
            ActivatableStack::new(&mut ui.tree, root, InputRoutePolicy::GAME_AND_UI).unwrap();
        stack
            .push(&mut ui.tree, pause, InputRoutePolicy::UI_ONLY)
            .unwrap();
        let tile = ui.tree.find_unique_by_key(root, "sword").unwrap();
        let key = ui.tree.shared_element_key(tile).unwrap();
        let start = ui.tree.paint_bounds(tile).unwrap();
        ui.with_mount(|tree, store, controls, mount| {
            let result = host
                .request_and_publish(
                    RouteOutlet::new(tree, store, controls, [mount], root, pause),
                    NavigationIntent::Push(Page::Detail),
                    size_of::<Page>(),
                    project,
                )
                .unwrap();
            assert!(matches!(result, NavigationOutcome::Committed { .. }));
        })
        .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        let detail = ui.tree.find_unique_by_key(root, "detail").unwrap();
        assert_ne!(tile, detail);
        assert_eq!(ui.tree.shared_element_key(detail), Some(key));
        let end = ui.tree.bounds(detail).unwrap();
        assert!(end.x > start.x && end.width > start.width);
        if reduced {
            assert!(ui.tree.flip_state(detail).is_none());
        } else {
            assert_eq!(ui.tree.paint_bounds(detail), Some(start));
            let mid = ui.pump(Duration::from_millis(80)).unwrap();
            assert_ne!(mid.wake(), WakeDemand::Parked);
            let halfway = ui.tree.paint_bounds(detail).unwrap();
            assert!((halfway.x - (start.x + end.x) * 0.5).abs() < 0.01);
            assert!((halfway.width - (start.width + end.width) * 0.5).abs() < 0.01);
            ui.pump(Duration::from_millis(80)).unwrap();
        }
        assert_eq!(ui.tree.paint_bounds(detail), Some(end));
        assert_eq!(ui.pump(Duration::ZERO).unwrap().wake(), WakeDemand::Parked);
        assert_idle(&mut ui, &mut host);

        let outcome = ui
            .with_mount(|tree, store, controls, mount| {
                stack
                    .dispatch_cancel_with(
                        tree,
                        P1,
                        ActiveInputDevice::Keyboard,
                        Default::default(),
                        |tree, _| {
                            let result = host
                                .request_and_publish(
                                    RouteOutlet::new(
                                        tree,
                                        store,
                                        controls,
                                        [&mut *mount],
                                        root,
                                        pause,
                                    ),
                                    NavigationIntent::Pop,
                                    0,
                                    project,
                                )
                                .unwrap();
                            assert!(matches!(result, NavigationOutcome::Committed { .. }));
                            BackDisposition::Handled
                        },
                    )
                    .unwrap()
                    .1
            })
            .unwrap();
        assert_eq!(outcome, CancelOutcome::ChildRoute(BackDisposition::Handled));
        ui.pump_until_settled().unwrap();
        assert_eq!(stack.active_node(), pause);
        assert!(ui.tree.layer_open_generation(pause).is_some());
        let (_, outcome) = ui
            .with_mount(|tree, store, controls, _| {
                let response = controls.dispatch(
                    tree,
                    store,
                    root,
                    fret_core::InputEvent::KeyDown {
                        stroke: fret_core::KeyStroke::logical(
                            fret_core::KeyCode::Escape,
                            Default::default(),
                        ),
                        repeat: false,
                    },
                    Default::default(),
                );
                stack
                    .settle_cancel_response(
                        tree,
                        response,
                        |tree, attempt| {
                            if controls.manages_dismissal(attempt.root) {
                                controls.dismiss_attempt(tree, store, attempt);
                            } else {
                                assert!(tree.resolve_dismiss_attempt(attempt, true));
                            }
                        },
                        |_, _| panic!("shell already owns Escape"),
                    )
                    .unwrap()
            })
            .unwrap();
        assert_eq!(outcome, CancelOutcome::Dismissed { attempts: 1 });
        assert!(ui.tree.layer_open_generation(pause).is_none());
        assert_eq!(stack.active_node(), root);
    }
}

// A parked surface needs no layout or extraction. Sample the game clock, route and
// wake producers on each simulation tick, including any leftover FLIP work.
fn assert_idle(ui: &mut FretTester, host: &mut fret_base::navigation::RouteBranchMut<'_, Page>) {
    let root = ui.root();
    let start = ui.tree.frame_monotonic_ns();
    let (_, allocations) = measure_allocations(|| {
        for tick in 1..=120 {
            host.begin_frame();
            assert!(host.view().can_back());
            assert!(!host.restore_after_layout(&mut ui.tree, root, root));
            ui.tree.sample_frame_time(start + tick * 8_333_333);
            assert!(!ui.tree.tick_animations(1. / 120.));
            let wake = ui
                .tree
                .surface_wake_demand(root, ui.tree.frame_monotonic_ns());
            assert_eq!(wake.demand(), WakeDemand::Parked);
        }
    });
    assert_eq!(allocations, 0);
}

#[test]
fn exhausted_back_cannot_pop_dirty_mixer_or_pause() {
    let mut game = SplitPause::new();
    let tabs = &mut game.menus[0];
    push(tabs, Tab::Audio, Page::Mixer);
    tabs.tighten_limits(RouteLimits::default().with_max_requests_per_frame(1));
    tabs.active_mut()
        .update_guard(LeaveGuard::dirty("Discard mix?"), DraftRevision::new(1));
    tabs.active_mut().begin_frame();
    assert!(matches!(
        tabs.active_mut()
            .prepare_request(NavigationIntent::Reset(vec![]), 0)
            .finish(),
        NavigationOutcome::Rejected(_)
    ));
    game.cancel(P1, CancelOutcome::ChildRoute(BackDisposition::Blocked));
    assert_eq!(game.stack.active_node(), game.pause[0]);
    assert_eq!(game.menus[0].active().view().route(), &Page::Mixer);
    game.menus[0].active_mut().begin_frame();
    game.cancel(
        P1,
        CancelOutcome::ChildRoute(BackDisposition::AwaitingConfirmation),
    );
}
