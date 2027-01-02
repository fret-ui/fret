use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use accesskit_consumer::{Tree, TreeChangeHandler};
use fret_a11y::{Accessibility, GraftTarget, accesskit};
use fret_core::{
    Direction, DirtyFlags, NodeId, NodeKind, NodeStyle,
    layout::{AxisSizing, Edges, Length, Position, ViewportMetrics},
    observe::{CoreFrameStats, UiObserver},
    paint::PaintCache,
    semantics::SemanticsFlags,
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiBlueprint,
    asset::{AssetBytes, AssetLoader, AssetProvider, LoadOutcome, MemoryAssetProvider},
    frame::{SurfaceFrame, SurfaceFrameInput},
    patch::{MountDelta, MountOptions},
};
use fret_game::{
    combat::{
        CombatFeed, DamageNumberEvent, DamageNumberMotion, DamageNumberPool, FeedLane, KillFeed,
    },
    compass::CompassTape,
    hud_root::HudRoot,
    mount::{GAME_TAGS, GameHudMount, HudMountError, ResourceBarPaths},
    resource_bar::{ResourceBar, TrailDecay},
    telemetry::ThreatRing,
};
use fret_render::{Color, DrawList};
use fret_test::{FretTester, golden::CpuGoldenRenderer, measure_allocations};

const SIZE: (f32, f32) = (960.0, 540.0);
const MOTION: DamageNumberMotion = DamageNumberMotion::new(1.5, [12.0, -18.0], 12.0);
const DAMAGE: DamageNumberEvent = DamageNumberEvent::new(18.0, false);
const FORWARD: [f32; 3] = [0.0, 0.0, -1.0];

fn fixture() -> UiBlueprint {
    let mut files: Vec<(String, Vec<u8>)> = vec![
        (
            "app/fret.toml".into(),
            br#"
[package]
name = "play_in_editor_fixture"
version = "1.0.0"
role = "app"
entry = "src/play_in_editor.fret"

[dependencies]
"@fret_ui/icons" = { path = "../fret-ui-icons" }
"@fret_ui/app" = { path = "../fret-ui-app" }

[fonts.families]
"Inter Variable" = { files = ["fonts/InterVariable.ttf"], fallback = ["Inter", "Noto Sans", "system-ui", "sans-serif"] }

[i18n]
canonical = "locales/en.ftl"
"#
            .to_vec(),
        ),
        (
            "app/locales/en.ftl".into(),
            concat!(
                include_str!("../../../registries/fret-ui-studio/locales/en.ftl"),
                "\n",
                include_str!("../../../registries/fret-ui-game/locales/en.ftl"),
                "\n",
                include_str!("../../../registries/recipes/hud/locales/en.ftl"),
            )
            .as_bytes()
            .to_vec(),
        ),
        (
            "app/fonts/InterVariable.ttf".into(),
            include_bytes!("../../../registries/fret-ui-studio/fonts/InterVariable.ttf").to_vec(),
        ),
        (
            "app/src/play_in_editor.fret".into(),
            include_bytes!("fixtures/play_in_editor.fret").to_vec(),
        ),
    ];
    macro_rules! registry_sources {
        ($package:literal, $alias:literal, $($file:literal),+ $(,)?) => {
            $(files.push((
                concat!("app/src/", $alias, "/", $file).into(),
                include_bytes!(
                    concat!("../../../registries/", $package, "/src/", $file)
                ).to_vec(),
            ));)+
        };
    }
    registry_sources!(
        "fret-ui-studio",
        "studio",
        "components/status_bar.fret",
        "themes/dark.fret",
        "themes/density.fret",
        "themes/light.fret",
        "themes/high_contrast.fret",
    );
    registry_sources!(
        "fret-ui-game",
        "game",
        "tokens.fret",
        "components/hud_safe_frame.fret",
        "components/primitives.fret",
        "components/objective_banner.fret",
        "themes/desktop.fret",
        "themes/handheld.fret",
        "themes/tv.fret",
        "themes/high_contrast.fret",
    );
    // StatusBar imports Kbd from @fret_ui/app/core, which also depends on icons.
    let mut assets = fret_ui_assets::BuiltinAssetProvider::new();
    for package in assets.manifest().packages() {
        let dir = match package.package_id() {
            "@fret_ui/icons" => "fret-ui-icons",
            "@fret_ui/app" => "fret-ui-app",
            _ => continue,
        };
        for entry in package.assets() {
            let rel = entry.uri().strip_prefix(package.package_id()).unwrap();
            let fret_data::asset::AssetStatus::Ready { bytes, .. } =
                fret_data::asset::AssetProvider::fetch(&mut assets, entry.uri())
            else {
                panic!("missing embedded asset {}", entry.uri());
            };
            files.push((format!("{dir}{rel}"), bytes.as_ref().to_vec()));
        }
    }
    files.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    UiBlueprint::from_package_files_with_tags("app", files, GAME_TAGS).unwrap()
}

fn hud(bar: &ResourceBar) -> (FretTester, ResourceBarPaths) {
    let mut store = DataStore::new();
    let paths = ResourceBarPaths::bind(&mut store, "play.health").unwrap();
    assert!(paths.publish(&mut store, bar.project()));
    let progress = store.key("play.objective");
    let status = store.path("editor.status");
    assert!(store.set_typed(progress, 0.25_f64));
    assert!(store.set(status, "Scene ready".into()));
    let light = store.key("editor.light_palette");
    let tv = store.key("play.tv");
    assert!(store.set_typed(light, false));
    assert!(store.set_typed(tv, false));
    let mut ui = FretTester::mount_with_options(
        fixture(),
        "PlayInEditor",
        SIZE,
        GAME_TAGS,
        store,
        MountOptions::default().with(|options| options.track_changes = true),
    )
    .unwrap();
    let initial = ui.pump(Duration::ZERO).unwrap();
    assert!(
        initial.stats().layout_passes > 0,
        "layout counter must observe initial layout"
    );
    (ui, paths)
}

fn node(ui: &FretTester, handle: &str) -> NodeId {
    ui.mounted()
        .unwrap()
        .named_node(handle)
        .unwrap_or_else(|| panic!("missing {handle}"))
}

fn text(ui: &FretTester, node: NodeId) -> &str {
    ui.tree.text_content(node).unwrap().as_str()
}

fn attach(ui: &mut FretTester, key: &str) -> GameHudMount {
    let node = node(ui, key);
    ui.with_mount(|tree, store, _, mount| GameHudMount::attach(tree, store, mount, node))
        .unwrap()
        .unwrap()
}

fn pooled_text_hud(tag: &str) -> FretTester {
    pooled_text_hud_with_keys(tag, [0, 1, 2])
}

fn pooled_text_hud_with_keys(tag: &str, [a, b, c]: [u64; 3]) -> FretTester {
    let source = format!(
        r#"@fret(1)
export component Main() {{
    {tag} &pool {{
        text &active("", item_key: {a}u64, w: 120px, h: 24px, overflow: .clip, opacity: 0) as part slot
        frame &faded(item_key: {b}u64, w: 120px, h: 24px, opacity: 0.25) as part slot {{
            text &faded_text("", w: 120px, h: 24px, overflow: .clip)
        }}
        text &unused("Placeholder", item_key: {c}u64, w: 120px, h: 24px, opacity: 0) as part slot
    }}
}}"#,
    );
    let mut ui = FretTester::mount_with_options(
        fret_data::blueprint::parse_blueprint_with_tags(&source, GAME_TAGS).unwrap(),
        "Main",
        SIZE,
        GAME_TAGS,
        DataStore::new(),
        MountOptions::default().with(|options| options.track_changes = true),
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    ui
}

#[test]
fn world_marker_detach_restores_authored_slot_opacity_after_rebinding() {
    let mut ui = pooled_text_hud("game_world_markers");
    let hidden = node(&ui, "active");
    let faded = node(&ui, "faded");
    let mut mount = attach(&mut ui, "pool");
    for _ in 0..2 {
        assert_eq!(ui.tree.style(hidden).unwrap().opacity, 0.0);
        assert_eq!(ui.tree.style(faded).unwrap().opacity, 0.25);
        assert!(mount.project_world_markers(&mut ui.tree, &[]));
        assert_eq!(ui.tree.style(faded).unwrap().opacity, 0.0);
        ui.with_mount(|tree, store, _, mounted| {
            mount
                .sync(
                    tree,
                    store,
                    mounted,
                    &MountDelta::default().with(|options| options.props_changed = vec![faded]),
                )
                .unwrap();
        })
        .unwrap();
        mount.detach(&mut ui.tree);
        assert_eq!(ui.tree.style(hidden).unwrap().opacity, 0.0);
        assert_eq!(ui.tree.style(faded).unwrap().opacity, 0.25);
        mount = attach(&mut ui, "pool");
    }

    assert!(mount.project_world_markers(&mut ui.tree, &[]));
    assert!(ui.tree.retire_occupant(faded).is_some());
    ui.tree.node_mut(faded).unwrap().set_opacity(0.75).unwrap();
    mount.detach(&mut ui.tree);
    assert_eq!(ui.tree.style(faded).unwrap().opacity, 0.75);
}

#[test]
fn damage_numbers_detach_clears_active_and_expired_slots() {
    let mut ui = pooled_text_hud("game_damage_numbers");
    let mut mount = attach(&mut ui, "pool");
    let active = node(&ui, "active");
    let faded = node(&ui, "faded");
    let faded_text = node(&ui, "faded_text");
    let unused = node(&ui, "unused");
    let active_bounds = ui.tree.paint_bounds(active).unwrap();

    let mut pool = DamageNumberPool::new(2);
    let critical = DamageNumberEvent::new(DAMAGE.amount(), true);
    assert_eq!(pool.spawn_at(critical, MOTION, [8.0, 12.0]), Some(0));
    assert_eq!(pool.spawn(DAMAGE, MOTION.with_duration(0.25)), Some(1));
    assert!(mount.project_damage(&mut ui.tree, &pool));
    assert_eq!(ui.tree.style(faded).unwrap().opacity, 1.0);
    pool.tick(0.25);
    assert!(mount.project_damage(&mut ui.tree, &pool));
    assert_eq!(text(&ui, active), "18!");
    assert_eq!(text(&ui, faded_text), "18");
    assert!(ui.tree.style(active).unwrap().opacity > 0.0);
    assert_eq!(ui.tree.style(faded).unwrap().opacity, 0.0);
    assert_eq!(ui.tree.state_attr(active, "data-critical"), Some("true"));
    assert_ne!(ui.tree.paint_bounds(active).unwrap(), active_bounds);

    mount.detach(&mut ui.tree);

    assert_eq!(text(&ui, active), "");
    assert_eq!(text(&ui, faded_text), "");
    assert_eq!(text(&ui, unused), "Placeholder");
    assert_eq!(ui.tree.style(active).unwrap().opacity, 0.0);
    assert_eq!(ui.tree.style(faded).unwrap().opacity, 0.25);
    assert_eq!(ui.tree.state_attr(active, "data-critical"), None);
    assert_eq!(ui.tree.paint_bounds(active).unwrap(), active_bounds);
    assert!(!mount.project_damage(&mut ui.tree, &pool));
}

#[test]
fn combat_feed_detach_clears_active_and_expired_slots() {
    let mut ui = pooled_text_hud("game_combat_feed");
    let mut mount = attach(&mut ui, "pool");
    let active = node(&ui, "active");
    let faded = node(&ui, "faded");
    let faded_text = node(&ui, "faded_text");
    let unused = node(&ui, "unused");

    let lane = FeedLane::Regular;
    let mut feed = CombatFeed::new(2, 0);
    assert!(feed.record(lane, 1, "Loot", 1, 2.0));
    assert!(feed.record(lane, 2, "Assist", 1, 0.25));
    let format = |entry: &fret_game::combat::FeedEntry<i32, &str>, buffer: &mut [u8; 64]| {
        let bytes = entry.payload().as_bytes();
        buffer[..bytes.len()].copy_from_slice(bytes);
        bytes.len()
    };
    assert!(mount.project_combat_feed(&mut ui.tree, &feed, lane, format));
    assert_eq!(ui.tree.state_attr(faded, "data-state"), Some("active"));
    feed.tick(0.25);
    assert!(mount.project_combat_feed(&mut ui.tree, &feed, lane, format));
    assert_eq!(text(&ui, active), "Loot");
    assert_eq!(text(&ui, faded_text), "Assist");
    assert_eq!(ui.tree.style(active).unwrap().opacity, 1.0);
    assert_eq!(ui.tree.style(faded).unwrap().opacity, 0.0);
    assert_eq!(ui.tree.state_attr(active, "data-state"), Some("active"));
    assert_eq!(ui.tree.state_attr(faded, "data-state"), Some("vacant"));

    mount.detach(&mut ui.tree);

    assert_eq!(text(&ui, active), "");
    assert_eq!(text(&ui, faded_text), "");
    assert_eq!(text(&ui, unused), "Placeholder");
    assert_eq!(ui.tree.style(active).unwrap().opacity, 0.0);
    assert_eq!(ui.tree.style(faded).unwrap().opacity, 0.25);
    assert_eq!(ui.tree.state_attr(active, "data-state"), None);
    assert_eq!(ui.tree.state_attr(faded, "data-state"), None);
    assert!(!mount.project_combat_feed(&mut ui.tree, &feed, lane, format));
}

#[test]
fn kill_feed_projects_the_newest_live_window_in_slot_order() {
    let lane = FeedLane::Regular;
    let mut feed = KillFeed::new(7, 0);
    for (key, label) in ["A", "B", "C", "D", "E", "F"].into_iter().enumerate() {
        assert!(feed.record(lane, key, label, 1, 10.0));
    }
    let format = |entry: &fret_game::combat::FeedEntry<usize, &str>, buf: &mut [u8; 64]| {
        let bytes = entry.payload().as_bytes();
        buf[..bytes.len()].copy_from_slice(bytes);
        bytes.len()
    };
    let mut ui = live_recipe("CombatFeed");
    let mount = recipe_mount(&mut ui, "hud-combat-feed");
    let root = ui.tree.find_by_key(ui.root(), "hud-combat-feed").unwrap();
    let mut check = |feed: &KillFeed<usize, &str>, expected: [&str; 6]| {
        assert!(mount.project_combat_feed(&mut ui.tree, feed, lane, format));
        assert_eq!(ui.tree.children(root).len(), expected.len());
        for (&slot, label) in ui.tree.children(root).iter().zip(expected) {
            assert_eq!(text(&ui, ui.tree.children(slot)[0]), label);
            assert_eq!(
                ui.tree.semantic_node(slot).unwrap().label.as_deref(),
                Some(label)
            );
        }
    };
    assert!(feed.record(lane, 6, "G", 1, 0.1));
    check(&feed, ["B", "C", "D", "E", "F", "G"]);
    feed.tick(0.1);
    check(&feed, ["A", "B", "C", "D", "E", "F"]);
    assert!(feed.record(lane, 6, "G", 1, 0.1));
    assert!(feed.record(lane, 6, "G x2", 1, 2.0));
    assert!(feed.record(lane, 4, "E x2", 1, 2.0));
    feed.tick(0.1);
    check(&feed, ["B", "C", "D", "E x2", "F", "G x2"]);
    assert_eq!(feed.entries(lane).next_back().unwrap().count(), 2);

    let mut sparse = pooled_text_hud_with_keys("game_combat_feed", [9, 2, 5]);
    let sparse_mount = attach(&mut sparse, "pool");
    assert!(sparse_mount.project_combat_feed(&mut sparse.tree, &feed, lane, format));
    let labels = ["faded_text", "unused", "active"].map(|key| text(&sparse, node(&sparse, key)));
    assert_eq!(labels, ["E x2", "F", "G x2"]);
}

#[test]
fn vacant_combat_feed_slots_leave_accesskit_without_losing_layout_or_occupancy() {
    let mut ui = pooled_text_hud("game_combat_feed");
    let carrier = node(&ui, "faded");
    let text_node = node(&ui, "faded_text");
    let unused = node(&ui, "unused");
    let bounds = ui.tree.bounds(carrier).unwrap();
    let occupant = ui.tree.occupant_id(carrier).unwrap();
    let mount = attach(&mut ui, "pool");
    let lane = FeedLane::Regular;
    let mut feed = CombatFeed::new(2, 0);
    let format = |entry: &fret_game::combat::FeedEntry<i32, &str>, buffer: &mut [u8; 64]| {
        let bytes = entry.payload().as_bytes();
        buffer[..bytes.len()].copy_from_slice(bytes);
        bytes.len()
    };
    let root = ui.root();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut layout = TextLayoutCache::new();
    let graft = GraftTarget::new(accesskit::TreeId::ROOT, 1.0);
    let initial = bridge.update(&ui.tree, root, &mut layout, graft);
    let mut initial = initial.into_iter();
    let mut consumer = Tree::new(initial.next().unwrap(), true);
    let mut changes = Changes::default();
    for update in initial {
        consumer.update_and_process_changes(update, &mut changes);
    }
    assert!(bridge.published_id(unused).is_none());
    assert!(bridge.published_id(text_node).is_none());

    assert!(feed.record(lane, 1, "Loot", 1, 2.0));
    for (key, label) in [(2, "Assist"), (3, "Shield")] {
        assert!(feed.record(lane, key, label, 1, 0.25));
        assert!(mount.project_combat_feed(&mut ui.tree, &feed, lane, format));
        for update in bridge.update(&ui.tree, root, &mut layout, graft) {
            consumer.update_and_process_changes(update, &mut changes);
        }
        let live_id = bridge.published_id(text_node).unwrap();
        assert!(
            consumer
                .state()
                .node_by_tree_local_id(live_id, accesskit::TreeId::ROOT)
                .is_some()
        );
        assert_eq!(text(&ui, text_node), label);
        assert_eq!(
            ui.tree.semantic_node(carrier).unwrap().label.as_deref(),
            Some(label)
        );
        feed.tick(0.25);
        assert!(mount.project_combat_feed(&mut ui.tree, &feed, lane, format));
        for update in bridge.update(&ui.tree, root, &mut layout, graft) {
            consumer.update_and_process_changes(update, &mut changes);
        }
        assert!(
            consumer
                .state()
                .node_by_tree_local_id(live_id, accesskit::TreeId::ROOT)
                .is_none()
        );
        assert_eq!(ui.tree.bounds(carrier), Some(bounds));
        assert!(occupant.is_live_in(&ui.tree));
    }
}

#[test]
fn resource_damage_paths_are_opt_in_and_publish_without_allocating() {
    let mut store = DataStore::new();
    let mut bar = ResourceBar::new(
        1.0,
        0.0,
        TrailDecay::Linear {
            units_per_second: 1.0,
        },
    );
    bar.set_hit_flash_duration(0.25);
    let legacy = ResourceBarPaths::bind(&mut store, "legacy").unwrap();
    assert!(legacy.publish(&mut store, bar.project()));
    assert!(store.find_path("legacy.hit_flash").is_none());
    assert!(store.find_path("legacy.last_damage_span").is_none());

    let paths = ResourceBarPaths::bind_with_damage(&mut store, "health").unwrap();
    let flash = store.key::<f64>("health.hit_flash");
    let span = store.key::<[f32; 2]>("health.last_damage_span");
    assert!(paths.publish(&mut store, bar.project()));
    assert_eq!(store.get_typed(flash), Some(0.0));
    assert_eq!(store.get(span.id()), Some(&fret_core::UiValue::Null));
    bar.set_current(0.75);
    assert!(paths.publish(&mut store, bar.project()));
    assert_eq!(store.get_typed(flash), Some(1.0));
    assert_eq!(store.get_typed(span), Some([0.75, 1.0]));
    bar.tick(0.5);
    assert!(paths.publish(&mut store, bar.project()));
    assert_eq!(store.get(span.id()), Some(&fret_core::UiValue::Null));

    let (_, allocations) = measure_allocations(|| {
        for _ in 0..120 {
            bar.set_current(1.0);
            bar.set_current(0.5);
            assert!(paths.publish(&mut store, bar.project()));
            bar.tick(0.125);
            assert!(paths.publish(&mut store, bar.project()));
            assert_eq!(store.get_typed(flash), Some(0.5));
            assert_eq!(store.get_typed(span), Some([0.5, 1.0]));
            bar.tick(0.375);
            assert!(paths.publish(&mut store, bar.project()));
            assert!(!paths.publish(&mut store, bar.project()));
        }
    });
    assert_eq!(allocations, 0);
    assert_eq!(store.get(span.id()), Some(&fret_core::UiValue::Null));
    assert_eq!(store.get_typed(flash), Some(0.0));
}

#[test]
fn recipe_copy_is_installed_before_announcement_and_updates_a_held_cell() {
    use fret_core::{ActiveInputDevice, InputEvent, SeatId};
    use fret_game::slot_transfer::{SlotTransferCopy, install_recipe_copy};

    let source = r#"@fret(1)
extern readonly held: String
component Bag() wraps headless::SlotTransfer {
    row(key: "bag") {
        frame(key: "transfer-picked", display: .none, a11y_label: "Gegenstand aufgenommen")
        frame(key: "transfer-rejected", display: .none, a11y_label: "Ablegen abgelehnt")
        frame(key: "transfer-cancelled", display: .none, a11y_label: "Transfer abgebrochen")
        frame(key: "transfer-dropped", display: .none, a11y_label: "Gegenstand abgelegt")
        frame(key: "transfer-held", display: .none, a11y_label: held)
        frame(key: "slot", w: 48dp, h: 48dp, item_key: 1u64) @wire(headless::SlotTransfer::Slot) as export part slot: Skin<Paint>
    }
}
export component Scene() { Bag() }"#;
    let mut store = DataStore::new();
    let held = store.path("held");
    assert!(store.set(held, "Aufgenommen".into()));
    let mut ui = FretTester::mount_with_store(
        fret_data::parse_blueprint(source).unwrap(),
        "Scene",
        (200.0, 100.0),
        fret_base::CONTROL_TAGS,
        store,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let surface = ui.root();
    let slot = ui.tree.find_unique_by_key(surface, "slot").unwrap();
    let root = ui.tree.find_unique_by_key(surface, "bag").unwrap();
    assert!(
        ui.base.control(root).is_some(),
        "recipe has a mounted controller"
    );
    assert!(
        SlotTransferCopy::from_recipe(&ui.tree, root).is_some(),
        "recipe has five authored messages"
    );
    let mut cursor = ui.tree.subscribe_a11y_announcements(surface);
    assert!(install_recipe_copy(&mut ui.base, &mut ui.tree, root));
    assert!(ui.tree.set_focus_in(surface, slot));
    assert!(
        ui.dispatch(InputEvent::Confirm {
            device: ActiveInputDevice::Gamepad,
            seat: SeatId::PRIMARY
        })
        .consumed
    );
    let messages = cursor.pull(&ui.tree);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].text(), "Gegenstand aufgenommen");
    assert_eq!(
        ui.tree.semantic_node(slot).unwrap().description.as_deref(),
        Some("Aufgenommen")
    );

    assert!(ui.store.set(held, "Pris".into()));
    ui.pump(Duration::ZERO).unwrap();
    assert!(install_recipe_copy(&mut ui.base, &mut ui.tree, root));
    assert_eq!(
        ui.tree.semantic_node(slot).unwrap().description.as_deref(),
        Some("Pris")
    );
    assert!(!cursor.has_pending(&ui.tree));
    assert!(!install_recipe_copy(&mut ui.base, &mut ui.tree, slot));
}

#[test]
fn resource_bar_mirrors_all_four_physical_intervals_in_rtl() {
    let mut bar = ResourceBar::new(
        0.75,
        1.0,
        TrailDecay::Linear {
            units_per_second: 1.0,
        },
    );
    bar.set_current(0.5);
    bar.set_preview_delta(-0.25);
    bar.set_shield(0.125);
    let (mut ui, _) = hud(&bar);
    let mount = attach(&mut ui, "health");
    let nodes = ["current", "ghost", "preview", "shield"].map(|key| node(&ui, key));
    let health = node(&ui, "health");
    assert!(mount.project_resource(&mut ui.tree, bar.project()));
    ui.pump(Duration::ZERO).unwrap();
    let ltr = nodes.map(|node| ui.tree.paint_bounds(node).unwrap());
    ui.tree.set_root_language(Direction::Rtl, None);
    ui.pump(Duration::ZERO).unwrap();
    assert!(mount.project_resource(&mut ui.tree, bar.project()));
    ui.pump(Duration::ZERO).unwrap();
    let root = ui.tree.bounds(health).unwrap();
    for (node, bounds) in nodes.into_iter().zip(ltr) {
        let rtl = ui.tree.paint_bounds(node).unwrap();
        assert_eq!(rtl.width, bounds.width);
        assert_eq!(
            rtl.x - root.x,
            root.width - (bounds.x - root.x + bounds.width)
        );
    }
}

fn forward(yaw: f32) -> [f32; 3] {
    let (sin, cos) = yaw.to_radians().sin_cos();
    [sin, 0.0, -cos]
}

#[derive(Default)]
struct LayoutCount(AtomicUsize);

impl UiObserver for LayoutCount {
    fn on_frame(&self, stats: CoreFrameStats) {
        self.0.fetch_add(stats.layout_passes, Ordering::Relaxed);
    }
}

#[test]
fn mounted_120_hz_game_telemetry_paints_without_allocating_or_relayout() {
    let mut bar = ResourceBar::new(
        1.0,
        0.125,
        TrailDecay::Linear {
            units_per_second: 0.5,
        },
    );
    let (mut ui, paths) = hud(&bar);
    let mut opaque_shield = bar.project();
    opaque_shield.shield = 1.0;
    assert!(paths.publish(&mut ui.store, opaque_shield));
    let root = ui.tree.parent(node(&ui, "health")).unwrap();
    let sticky_style = NodeStyle::default().with(|style| {
        style.width = Length::Px(1.0);
        style.height = Length::Px(1.0);
        style.position = Position::Sticky;
    });
    for _ in 0..9 {
        let sticky = ui.tree.spawn(NodeKind::Box, sticky_style.clone());
        ui.tree.append_child(root, sticky).unwrap();
    }
    ui.pump(Duration::ZERO).unwrap();
    let health = attach(&mut ui, "health");
    let compass = attach(&mut ui, "tape");
    let threats = attach(&mut ui, "threats");
    let damage = attach(&mut ui, "damage");
    let tape = CompassTape::new(90.0, 0.0).unwrap();
    let mut ring = ThreatRing::new(1);
    let mut pool = DamageNumberPool::new(1);
    assert_eq!(ring.record(FORWARD, 1.0, 1.5), Some(0));
    assert_eq!(pool.spawn(DAMAGE, MOTION), Some(0));
    let ids = [
        "current",
        "ghost",
        "preview",
        "shield_ink",
        "waypoint",
        "bearing",
        "damage_number",
    ]
    .map(|key| node(&ui, key));
    let [
        current,
        ghost,
        preview,
        shield_ink,
        waypoint,
        _bearing,
        damage_number,
    ] = ids;
    assert!(health.project_resource(&mut ui.tree, bar.project()));
    assert!(compass.project_compass(&mut ui.tree, &[tape.project(-30.0, 0.0, 1.0)]));
    assert!(threats.project_threats(&mut ui.tree, &ring, forward(-30.0)));
    assert!(damage.project_damage(&mut ui.tree, &pool));
    ui.pump(Duration::ZERO).unwrap();
    let timestep = 1.0 / 120.0;
    let mut text = TextLayoutCache::new();
    let glyph = &ui.draw_list().glyphs()[0];
    text.register_font_blob(ui.glyph_font(glyph.key.font_id).unwrap().face.data.clone());
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();
    let input = SurfaceFrameInput::new(ui.root(), ViewportMetrics::new(SIZE.into()), 1.0, timestep);
    let mut present = |ui: &mut FretTester| {
        SurfaceFrame::new(
            &mut ui.tree,
            &mut ui.store,
            &mut text,
            &mut cache,
            &mut list,
        )
        .finish(input, |input, tree, text| {
            input.layout(tree, text);
            None
        })
    };
    present(&mut ui);
    let bearing_ink = node(&ui, "bearing_ink");
    let layout_bounds = ids.map(|id| ui.tree.bounds(id).unwrap());
    let initial_waypoint = ui.tree.paint_bounds(waypoint).unwrap();
    let initial_damage = ui.tree.paint_bounds(damage_number).unwrap();
    let initial_threat_ink = ui.tree.paint_bounds(bearing_ink).unwrap();
    let observer = Arc::new(LayoutCount::default());
    ui.tree.set_observer(Some(observer.clone()));
    // Warm the changed paint transforms and opacity lanes before taking the budget.
    let mut warming = bar.project();
    warming.current = 0.5;
    warming.ghost_trail = 0.8;
    warming.preview = 0.4;
    warming.shield = 0.25;
    assert!(health.project_resource(&mut ui.tree, warming));
    assert!(compass.project_compass(&mut ui.tree, &[tape.project(1.0, 0.0, 1.0)]));
    assert!(threats.project_threats(&mut ui.tree, &ring, forward(1.0)));
    pool.tick(timestep);
    assert!(damage.project_damage(&mut ui.tree, &pool));
    assert!(present(&mut ui).repainted());
    let (_, allocations) = measure_allocations(|| {
        let ui = &mut ui;
        for frame in 1..=120 {
            let fraction = frame as f32 / 120.0;
            if frame == 1 {
                bar.set_current(0.5);
            }
            bar.set_preview_delta(-0.2 * fraction);
            bar.set_shield(fraction);
            bar.tick(timestep);
            ring.tick(timestep);
            pool.tick(timestep);
            let sample = bar.project();
            assert!(health.project_resource(&mut ui.tree, sample));
            let yaw = -30.0 + 60.0 * fraction;
            assert!(compass.project_compass(&mut ui.tree, &[tape.project(yaw, 0.0, 1.0)]));
            assert!(threats.project_threats(&mut ui.tree, &ring, forward(yaw)));
            assert!(damage.project_damage(&mut ui.tree, &pool));
            let presented = present(ui);
            assert!(presented.repainted(), "frame {frame} must repaint");
            assert_eq!(observer.0.load(Ordering::Relaxed), 0, "frame {frame}");
        }
    });
    assert_eq!(allocations, 0);
    assert_eq!(ids.map(|id| ui.tree.bounds(id).unwrap()), layout_bounds);
    assert_eq!(
        ui.tree.paint_bounds(current).unwrap().width,
        layout_bounds[0].width * 0.5
    );
    assert!(
        (ui.tree.paint_bounds(ghost).unwrap().width - layout_bounds[1].width * 0.5625).abs() < 0.01
    );
    assert!(
        (ui.tree.paint_bounds(preview).unwrap().width - layout_bounds[2].width * 0.2).abs() < 0.01
    );
    assert_eq!(ui.tree.style(shield_ink).unwrap().opacity, 1.0);
    assert!(ui.tree.paint_bounds(waypoint).unwrap().x < initial_waypoint.x);
    assert!(ui.tree.paint_bounds(damage_number).unwrap().y < initial_damage.y);
    assert_ne!(
        ui.tree.paint_bounds(bearing_ink).unwrap(),
        initial_threat_ink
    );
    assert!(ui.tree.style(damage_number).unwrap().opacity < 0.5);
    assert_eq!(ui.check_layout_anomalies(), []);

    ui.tree.mark_dirty(ui.root(), DirtyFlags::PAINT);
    ui.pump(Duration::ZERO).unwrap();
    let rendered = CpuGoldenRenderer::default()
        .capture(&ui)
        .unwrap()
        .into_image();
    let hud_backdrop = rendered.pixel(0, rendered.size()[1] - 1).unwrap();
    let tape_bounds = ui.tree.bounds(node(&ui, "tape")).unwrap();
    let tape_backdrop = rendered
        .pixel(tape_bounds.x as u32, tape_bounds.y as u32 + 1)
        .unwrap();
    for (key, backdrop) in [
        ("waypoint", tape_backdrop),
        ("bearing_ink", hud_backdrop),
        ("damage_number", hud_backdrop),
    ] {
        let bounds = ui.tree.paint_bounds(node(&ui, key)).unwrap();
        assert!(rendered.ink_bounds(bounds, backdrop, 3).is_some(), "{key}");
    }
}

#[test]
fn hud_layout_keeps_content_inside_the_local_safe_area_in_rtl() {
    let mut ui = FretTester::mount(
        fret_data::blueprint::parse_blueprint_with_tags(
            r#"@fret(1)
export component Main() {
    row(w: 960px, h: 320px) {
        frame(w: 640px, h: 320px)
        frame &pane(w: 320px, h: 320px, direction: .rtl) {
            host_slot &hud(key: "hud", w: .fill, h: .fill)
        }
    }
}"#,
            GAME_TAGS,
        )
        .unwrap(),
        "Main",
        (960.0, 320.0),
        &[],
    )
    .unwrap();
    let host = node(&ui, "hud");
    assert!(ui.mounted().unwrap().is_host_container(host));
    let content = ui
        .tree
        .spawn_child(host, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let fill = ui
        .tree
        .spawn_child(
            content,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.w = Some(AxisSizing::Length(Length::Percent(100.0)));
                style.h = Some(AxisSizing::Length(Length::Percent(100.0)));
            }),
        )
        .unwrap();
    let pane_metrics = ViewportMetrics::new([320.0, 320.0]).with_safe_area(Edges {
        left: 40.0,
        right: 4.0,
        top: 24.0,
        bottom: 16.0,
    });
    let hud = HudRoot::new(0.8).unwrap();
    let local = hud
        .apply_layout(&mut ui.tree, content, pane_metrics)
        .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let pane = ui.tree.bounds(node(&ui, "pane")).unwrap();
    let laid_out = ui.tree.bounds(content).unwrap();
    assert_eq!(ui.tree.resolved_layout_direction(content), Direction::Rtl);
    assert_eq!(laid_out, local.translated([pane.x, pane.y]));
    assert_eq!(ui.tree.bounds(fill), Some(laid_out));
    assert_eq!(local.width, 224.0);
    assert_eq!(local.height, 280.0);
}

#[test]
fn warmed_threat_and_damage_pools_tick_and_reuse_slots_without_allocating() {
    let mut ring = ThreatRing::new(8);
    let mut pool = DamageNumberPool::new(8);
    let motion = MOTION.with_duration(0.125);
    assert_eq!(ring.record(FORWARD, 1.0, 0.125), Some(0));
    assert_eq!(pool.spawn(DAMAGE, motion), Some(0));
    let (_, allocs) = measure_allocations(|| {
        for frame in 0..120 {
            let yaw = frame as f32;
            if frame % 15 == 0 {
                ring.record(forward(yaw), 0.5, motion.duration());
                pool.spawn(DAMAGE, motion);
            }
            for sample in ring.projections(forward(yaw)) {
                std::hint::black_box(sample);
            }
            for slot in 0..pool.capacity() {
                std::hint::black_box(pool.project(slot));
            }
            ring.tick(1.0 / 120.0);
            pool.tick(1.0 / 120.0);
        }
    });
    assert_eq!(allocs, 0);
}

#[derive(Default)]
struct Changes {
    labels: Vec<String>,
    values: Vec<f64>,
}

impl TreeChangeHandler for Changes {
    fn node_added(&mut self, _: &accesskit_consumer::NodeRef<'_>) {}

    fn node_updated(
        &mut self,
        old: &accesskit_consumer::NodeRef<'_>,
        new: &accesskit_consumer::NodeRef<'_>,
    ) {
        if new.role() == accesskit::Role::Status
            && old.label() != new.label()
            && let Some(label) = new.label()
        {
            self.labels.push(label);
        }
        if new.role() == accesskit::Role::ProgressIndicator
            && old.numeric_value() != new.numeric_value()
            && let Some(value) = new.numeric_value()
        {
            self.values.push(value);
        }
    }

    fn focus_moved(
        &mut self,
        _: Option<&accesskit_consumer::NodeRef<'_>>,
        _: Option<&accesskit_consumer::NodeRef<'_>>,
    ) {
    }
    fn node_removed(&mut self, _: &accesskit_consumer::NodeRef<'_>) {}
}

fn accessible<'a>(
    consumer: &'a Tree,
    bridge: &Accessibility,
    node: NodeId,
) -> accesskit_consumer::NodeRef<'a> {
    consumer
        .state()
        .node_by_tree_local_id(bridge.published_id(node).unwrap(), accesskit::TreeId::ROOT)
        .unwrap()
}

#[test]
fn single_tree_pie_preserves_lexical_themes_and_updates_live_accesskit() {
    let mut bar = ResourceBar::new(
        0.75,
        0.0,
        TrailDecay::Linear {
            units_per_second: 1.0,
        },
    );
    let (mut ui, _) = hud(&bar);
    let health = attach(&mut ui, "health");
    let health_node = node(&ui, "health");
    let studio = node(&ui, "studio");
    let objective = node(&ui, "objective_banner");
    let [banner] = ui.tree.children(objective) else {
        panic!("expected one objective banner");
    };
    let banner = *banner;
    let objective_meter = ui
        .mounted()
        .unwrap()
        .live_nodes()
        .find(|&id| {
            ui.tree.semantic_node(id).is_some_and(|semantic| {
                semantic.role == fret_core::semantics::SemanticsRole::ProgressIndicator
                    && semantic.label.as_deref() == Some("Secure relay")
            })
        })
        .unwrap();
    let mut environment = SurfaceEnvironment::new(ViewportMetrics::new(SIZE.into()), 1.0, 1.0);
    let root = ui.root();
    ui.store
        .set_surface_environment(&ui.tree, root, environment);
    assert!(health.project_resource(&mut ui.tree, bar.project()));
    ui.pump(Duration::ZERO).unwrap();
    let background = |ui: &FretTester, node| ui.tree.style(node).unwrap().background;
    let mut expected_panel = Color::from_hex("#0C0D10").unwrap();
    expected_panel.a = 0.98;
    assert_eq!(background(&ui, studio), Color::from_hex("#141416").unwrap());
    let game_panel = background(&ui, banner);
    assert!(
        (game_panel.r - expected_panel.r).abs() < 1e-6
            && (game_panel.g - expected_panel.g).abs() < 1e-6
            && (game_panel.b - expected_panel.b).abs() < 1e-6
            && (game_panel.a - expected_panel.a).abs() < 1e-5,
        "banner={game_panel:?} expected={expected_panel:?}"
    );
    let width = ui.tree.bounds(objective).unwrap().width;

    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut text = TextLayoutCache::new();
    let graft = GraftTarget::new(accesskit::TreeId::ROOT, 1.0);
    let mut initial = bridge.update(&ui.tree, root, &mut text, graft).into_iter();
    let mut consumer = Tree::new(initial.next().unwrap(), true);
    let mut changes = Changes::default();
    for update in initial {
        consumer.update_and_process_changes(update, &mut changes);
    }
    assert_eq!(
        accessible(&consumer, &bridge, studio).role(),
        accesskit::Role::Status
    );
    assert_eq!(
        accessible(&consumer, &bridge, studio).label().as_deref(),
        Some("Scene ready")
    );
    let meter = accessible(&consumer, &bridge, health_node);
    assert_eq!(meter.role(), accesskit::Role::ProgressIndicator);
    assert_eq!(meter.label().as_deref(), Some("Health"));
    assert_eq!(meter.numeric_value(), Some(75.0));
    assert_eq!(meter.max_numeric_value(), Some(100.0));
    assert_eq!(
        accessible(&consumer, &bridge, objective_meter).numeric_value(),
        Some(25.0)
    );

    let light = ui.store.key("editor.light_palette");
    let tv = ui.store.key("play.tv");
    assert!(ui.store.set_typed(light, true));
    assert!(ui.store.set_typed(tv, true));
    let status = ui.store.path("editor.status");
    let progress = ui.store.key("play.objective");
    assert!(ui.store.set(status, "Running simulation".into()));
    assert!(ui.store.set_typed(progress, 0.75_f64));
    bar.set_current(0.5);
    assert!(health.project_resource(&mut ui.tree, bar.project()));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.bounds(objective).unwrap().width, width * 1.5);
    assert_eq!(background(&ui, studio), Color::from_hex("#F4F4F5").unwrap());
    assert_eq!(background(&ui, banner), game_panel);
    changes = Changes::default();
    for update in bridge.update(&ui.tree, root, &mut text, graft) {
        consumer.update_and_process_changes(update, &mut changes);
    }
    assert_eq!(changes.labels, ["Running simulation"]);
    changes.values.sort_unstable_by(f64::total_cmp);
    assert_eq!(changes.values, [50.0, 75.0]);
    assert_eq!(
        accessible(&consumer, &bridge, health_node).numeric_value(),
        Some(50.0)
    );
    assert_eq!(
        accessible(&consumer, &bridge, objective_meter).numeric_value(),
        Some(75.0)
    );
    environment.high_contrast = true;
    ui.store
        .set_surface_environment(&ui.tree, root, environment);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(background(&ui, studio), Color::from_hex("#050506").unwrap());
    assert_eq!(background(&ui, banner), Color::BLACK);
    assert_eq!(node(&ui, "objective_banner"), objective);
    assert_eq!(ui.tree.parent(banner), Some(objective));
    assert_eq!(node(&ui, "studio"), studio);
    assert_eq!(ui.check_layout_anomalies(), []);
}

#[test]
fn mount_binding_rejects_foreign_trees_and_releases_removed_parts() {
    let bar = ResourceBar::new(
        0.5,
        0.0,
        TrailDecay::Linear {
            units_per_second: 1.0,
        },
    );
    let (mut ui, paths) = hud(&bar);
    let mut health = attach(&mut ui, "health");
    let (mut foreign, _) = hud(&bar);
    let health_node = node(&ui, "health");
    ui.with_mount(|tree, _, _, mount| {
        assert!(matches!(
            GameHudMount::attach(tree, &foreign.store, mount, health_node),
            Err(HudMountError::WrongMount)
        ));
    })
    .unwrap();
    assert!(!paths.publish(&mut foreign.store, bar.project()));
    assert!(!health.project_resource(&mut foreign.tree, bar.project()));
    assert_eq!(
        foreign
            .sync_mount(|tree, store, mount, delta| health.sync(tree, store, mount, &delta))
            .unwrap(),
        Err(HudMountError::WrongMount)
    );
    assert!(health.project_resource(&mut ui.tree, bar.project()));
    ui.with_mount(|tree, store, _, mount| {
        let delta = mount.unmount(tree, store);
        health.sync(tree, store, mount, &delta).unwrap();
    })
    .unwrap();
    assert!(!health.project_resource(&mut ui.tree, bar.project()));
}

#[test]
fn resource_fill_rebinding_does_not_allocate_when_occupants_are_unchanged() {
    let bar = ResourceBar::new(
        0.5,
        0.0,
        TrailDecay::Linear {
            units_per_second: 1.0,
        },
    );
    let (mut ui, _) = hud(&bar);
    let mut health = attach(&mut ui, "health");
    let fill = node(&ui, "current");
    let delta = MountDelta::default().with(|options| options.props_changed = vec![fill]);
    assert!(health.project_resource(&mut ui.tree, bar.project()));
    let painted = ui.tree.paint_bounds(fill).unwrap();
    ui.with_mount(|tree, store, _, mounted| {
        health.sync(tree, store, mounted, &delta).unwrap();
        let (_, allocations) = measure_allocations(|| {
            for _ in 0..120 {
                health.sync(tree, store, mounted, &delta).unwrap();
            }
        });
        assert_eq!(allocations, 0);
        assert_eq!(tree.paint_bounds(fill), Some(painted));
    })
    .unwrap();
}

#[test]
fn empty_hud_accepts_only_the_store_for_its_mount() {
    let blueprint = fret_data::blueprint::parse_blueprint_with_tags(
        "@fret(1)\nexport component Main() { game_damage_numbers &empty_damage }",
        GAME_TAGS,
    )
    .unwrap();
    let mut ui = FretTester::mount(blueprint, "Main", SIZE, GAME_TAGS).unwrap();
    let root = node(&ui, "empty_damage");
    let foreign = DataStore::new();
    ui.with_mount(|tree, store, _, mount| {
        assert!(matches!(
            GameHudMount::attach(tree, &foreign, mount, root),
            Err(HudMountError::WrongMount)
        ));
        let hud = GameHudMount::attach(tree, store, mount, root).unwrap();
        assert!(hud.project_damage(tree, &DamageNumberPool::new(0)));
    })
    .unwrap();
}

fn insert_live_recipe_game_sources(assets: &mut MemoryAssetProvider, entry: &str) {
    let manifest = format!(
        "[package]\nname = \"live-recipe\"\nversion = \"1.0.0\"\nrole = \"app\"\nentry = \"src/{entry}\"\n\n[i18n]\ncanonical = \"locales/en.ftl\"\n"
    );
    assets
        .insert(
            "fret.toml",
            AssetBytes::Shared(manifest.into_bytes().into()),
        )
        .unwrap();
    for (path, source) in [
        (
            "locales/en.ftl",
            concat!(
                include_str!("../../../registries/fret-ui-game/locales/en.ftl"),
                "\n",
                include_str!("../../../registries/recipes/hud/locales/en.ftl"),
            ),
        ),
        (
            "src/tokens.fret",
            include_str!("../../../registries/fret-ui-game/src/tokens.fret"),
        ),
        (
            "src/themes/desktop.fret",
            include_str!("../../../registries/fret-ui-game/src/themes/desktop.fret"),
        ),
        (
            "src/themes/handheld.fret",
            include_str!("../../../registries/fret-ui-game/src/themes/handheld.fret"),
        ),
        (
            "src/themes/high_contrast.fret",
            include_str!("../../../registries/fret-ui-game/src/themes/high_contrast.fret"),
        ),
        (
            "src/themes/tv.fret",
            include_str!("../../../registries/fret-ui-game/src/themes/tv.fret"),
        ),
        (
            "src/components/primitives.fret",
            include_str!("../../../registries/fret-ui-game/src/components/primitives.fret"),
        ),
        (
            "src/components/hud_safe_frame.fret",
            include_str!("../../../registries/fret-ui-game/src/components/hud_safe_frame.fret"),
        ),
        (
            "src/components/compound/prompt_legend.fret",
            include_str!(
                "../../../registries/fret-ui-game/src/components/compound/prompt_legend.fret"
            ),
        ),
        (
            "src/components/combat_vitals.fret",
            include_str!("../../../registries/fret-ui-game/src/components/combat_vitals.fret"),
        ),
        (
            "src/components/compound/scoreboard.fret",
            include_str!(
                "../../../registries/fret-ui-game/src/components/compound/scoreboard.fret"
            ),
        ),
        (
            "src/components/compound/compass_bar.fret",
            include_str!(
                "../../../registries/fret-ui-game/src/components/compound/compass_bar.fret"
            ),
        ),
        (
            "src/components/compass_bar.fret",
            include_str!("../../../registries/fret-ui-game/src/components/compass_bar.fret"),
        ),
        (
            "src/game.fret",
            "@fret(1)\nexport import \"./tokens.fret\"\nexport import \"./themes/desktop.fret\"\nexport import \"./components/primitives.fret\"\nexport import \"./components/hud_safe_frame.fret\"\nexport import \"./components/combat_vitals.fret\"\nexport import \"./components/compound/scoreboard.fret\"\nexport import \"./components/compass_bar.fret\"\n",
        ),
    ] {
        assets
            .insert(path, AssetBytes::Static(source.as_bytes()))
            .unwrap();
    }
}

fn live_recipe(entry: &str) -> FretTester {
    let mut assets = MemoryAssetProvider::default();
    insert_live_recipe_game_sources(&mut assets, "recipe.fret");
    let source = match entry {
        "ResourceBar" => include_str!("../../../registries/recipes/hud/src/resource_bar.fret"),
        "WorldMarkerPool" => include_str!("../../../registries/recipes/hud/src/world_markers.fret"),
        "CompassBar" => include_str!("../../../registries/recipes/hud/src/compass_bar.fret"),
        "ThreatRing" => include_str!("../../../registries/recipes/hud/src/threat_ring.fret"),
        "DamageNumberPool" => {
            include_str!("../../../registries/recipes/hud/src/damage_numbers.fret")
        }
        "CombatFeed" => include_str!("../../../registries/recipes/hud/src/combat_feed.fret"),
        _ => unreachable!(),
    }
    .replace("@fret_ui/game/themes", "./game.fret")
    .replace("@fret_ui/game", "./game.fret");
    assets
        .insert(
            "src/recipe.fret",
            AssetBytes::Shared(source.into_bytes().into()),
        )
        .unwrap();
    let uri = assets.package_roots().resolve("src/recipe.fret").unwrap();
    let LoadOutcome::Ready(blueprint) = AssetLoader::new(&mut assets, &mut Default::default())
        .with_custom_tags(GAME_TAGS)
        .load(&uri)
        .unwrap()
    else {
        panic!("recipe unavailable")
    };
    let mut ui = FretTester::mount_with_options(
        blueprint,
        entry,
        SIZE,
        GAME_TAGS,
        DataStore::new(),
        MountOptions::default().with(|options| options.track_changes = true),
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    ui
}

fn recipe_mount(ui: &mut FretTester, key: &str) -> GameHudMount {
    let root = ui.tree.find_by_key(ui.root(), key).unwrap();
    ui.with_mount(|tree, store, _, mount| GameHudMount::attach(tree, store, mount, root))
        .unwrap()
        .unwrap()
}

fn assert_rendered_arrow(ui: &FretTester, pin: NodeId, center: [f32; 2], [dx, dy]: [f32; 2]) {
    let rect = ui.tree.bounds(pin).unwrap();
    let origin = [rect.x + rect.width / 2., rect.y + rect.height / 2.];
    let draw = ui.draw_list();
    // Compose nested transforms so a due-east arrow with identity rotation
    // is checked at its draw site just like the other three directions.
    let mut pose = fret_render::Affine2d::IDENTITY;
    let mut stack = Vec::new();
    let mut outward = false;
    for command in draw.commands() {
        match *command {
            fret_render::DrawCmd::PushTransform(id) => {
                stack.push(pose);
                let m = draw.transform(id).unwrap();
                let column = |i: usize| [m[i][0], m[i][1]];
                pose = pose.compose(fret_render::Affine2d::from_cols(
                    column(0),
                    column(1),
                    column(3),
                ));
            }
            fret_render::DrawCmd::PopTransform => pose = stack.pop().unwrap(),
            fret_render::DrawCmd::GlyphRun { .. } => {
                let [x, y] = pose.point(origin);
                let [a, b, ..] = pose.to_cols_array();
                outward |= (a - dx).abs() < 1e-5
                    && (b - dy).abs() < 1e-5
                    && (x - center[0]).abs() < 0.01
                    && (y - center[1]).abs() < 0.01;
            }
            _ => {}
        }
    }
    assert!(
        outward,
        "the rendered glyph's positive X axis must point outward at {center:?} toward [{dx}, {dy}]"
    );
}

#[test]
fn marker_pool_rotates_about_each_edge_center_and_recycles_the_onscreen_diamond() {
    use fret_game::spatial::{WorldMarker, WorldMarkerPlacement, WorldMarkerProjection};
    use fret_render::Rect;
    let mut ui = live_recipe("WorldMarkerPool");
    let mut mount = recipe_mount(&mut ui, "hud-world-markers");
    let pin = ui.tree.find_by_key(ui.root(), "hud-marker-0").unwrap();
    let glyph = ui.tree.children(pin)[0];
    assert!(!ui.tree.eligibility(pin).is_a11y_projected());
    let matrix = [
        [1., 0., 0., 0.],
        [0., 1., 0., 0.],
        [0., 0., 1., 0.],
        [0., 0., 0., 1.],
    ];
    let viewport = Rect::new(0., 0., SIZE.0, SIZE.1);
    let safe = Rect::new(14., 14., SIZE.0 - 28., SIZE.1 - 28.);
    for [dx, dy] in [[0., -1.], [0., 1.], [1., 0.], [-1., 0.]] {
        let sample = WorldMarker::new(1, [dx * 2., -dy * 2., 0.5])
            .project(&matrix, viewport, safe, None)
            .unwrap();
        let WorldMarkerPlacement::Offscreen(edge) = sample.placement() else {
            panic!("expected offscreen edge")
        };
        assert!(
            (edge.angle_rad().cos() - dx).abs() < 1e-5
                && (edge.angle_rad().sin() - dy).abs() < 1e-5
        );
        assert!(mount.project_world_markers(&mut ui.tree, &[Some(sample)]));
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(text(&ui, glyph), "→");
        assert!(ui.tree.style(glyph).unwrap().drop_shadow.is_some());
        assert_eq!(
            ui.tree.style(pin).unwrap().border_color,
            fret_render::Color::from_hex("#FFE6AE").unwrap()
        );
        let bounds = ui.tree.paint_bounds(pin).unwrap();
        assert_rendered_arrow(&ui, pin, edge.position(), [dx, dy]);
        assert!(
            (bounds.x + 14. - edge.position()[0]).abs() < 0.01
                && (bounds.y + 14. - edge.position()[1]).abs() < 0.01,
            "{bounds:?} {edge:?}"
        );
        let ink = ui.tree.paint_bounds(glyph).unwrap();
        assert!(
            bounds.contains(ink.x, ink.y) && bounds.contains(ink.x + ink.width, ink.y + ink.height)
        );
        assert!(ui.tree.eligibility(pin).is_a11y_projected());
    }
    let onscreen =
        WorldMarkerProjection::new(1, WorldMarkerPlacement::Onscreen([200., 120.]), true);
    assert!(mount.project_world_markers(&mut ui.tree, &[Some(onscreen)]));
    assert_eq!(text(&ui, glyph), "◆");
    assert_eq!(ui.tree.style(pin).unwrap().opacity, 0.35);
    assert!(ui.tree.style(glyph).unwrap().drop_shadow.is_none());
    assert_eq!(
        ui.tree.style(pin).unwrap().border_color,
        fret_render::Color::from_hex("#90CBFB").unwrap()
    );
    let mut environment = SurfaceEnvironment::new(ViewportMetrics::new(SIZE.into()), 1.0, 1.0);
    environment.high_contrast = true;
    let root = ui.root();
    ui.store
        .set_surface_environment(&ui.tree, root, environment);
    ui.pump(Duration::ZERO).unwrap();
    ui.sync_mount(|tree, store, mounted, delta| mount.sync(tree, store, mounted, &delta))
        .unwrap()
        .unwrap();
    assert!(mount.project_world_markers(&mut ui.tree, &[Some(onscreen)]));
    assert_eq!(ui.tree.style(pin).unwrap().opacity, 1.0);
    assert_eq!(
        ui.tree.style(pin).unwrap().decoration.unwrap().border_style,
        fret_render::BorderStyle::Dashed
    );
    let behind = WorldMarkerProjection::new(
        onscreen.id(),
        WorldMarkerPlacement::Offscreen(fret_game::spatial::OffscreenIndicator::new(
            [40., 120.],
            0.,
            true,
        )),
        false,
    );
    assert!(mount.project_world_markers(&mut ui.tree, &[Some(behind)]));
    let style = ui.tree.style(pin).unwrap();
    assert_eq!(
        style.border_color,
        fret_render::Color::from_hex("#FCD17C").unwrap()
    );
    assert_eq!(
        style.decoration.unwrap().border_style,
        fret_render::BorderStyle::Solid
    );
    assert!(ui.tree.style(glyph).unwrap().drop_shadow.is_none());
    assert!(mount.project_world_markers(&mut ui.tree, &[]));
    assert!(!ui.tree.eligibility(pin).is_a11y_projected());
}

#[test]
fn resource_recipe_hides_unsampled_overlays_and_projects_from_the_right() {
    let mut ui = live_recipe("ResourceBar");
    ui.tree.set_root_language(Direction::Rtl, None);
    ui.pump(Duration::ZERO).unwrap();
    let mount = recipe_mount(&mut ui, "hud-resource");
    let [current, preview, shield] = ["current", "preview", "shield"].map(|key| {
        let mount = ui.mounted().unwrap();
        mount
            .live_nodes()
            .find(|&node| mount.part(node) == Some(key))
            .unwrap()
    });
    for node in [preview, shield] {
        assert_eq!(ui.tree.style(node).unwrap().opacity, 0.0);
    }
    let mut bar = ResourceBar::new(
        0.5,
        1.,
        TrailDecay::Linear {
            units_per_second: 1.,
        },
    );
    bar.set_preview_delta(-0.25);
    bar.set_shield(0.125);
    let edge = ui.tree.find_by_key(current, "hud-fill-edge").unwrap();
    let cap = (ui.tree.local_bounds(current).unwrap().width * 0.05).min(3.);
    for (ratio, expected) in [(0.01, 0.), (0.36, cap), (0.5, 0.)] {
        let mut sample = bar.project();
        sample.current = ratio;
        assert!(mount.project_resource(&mut ui.tree, sample));
        let rect = ui.tree.paint_bounds(edge).unwrap();
        assert!((rect.width - expected).abs() < 0.01, "{ratio} {rect:?}");
        if expected > 0. {
            assert!((rect.x - ui.tree.paint_bounds(current).unwrap().x).abs() < 0.01);
        }
    }
    assert!(mount.project_resource(&mut ui.tree, bar.project()));
    ui.pump(Duration::ZERO).unwrap();
    for (node, start, width) in [
        (current, 0.5, 0.5),
        (preview, 0.5, 0.25),
        (shield, 0.875, 0.125),
    ] {
        let track = ui.tree.bounds(node).unwrap();
        let painted = ui.tree.paint_bounds(node).unwrap();
        assert!(ui.tree.style(node).unwrap().opacity > 0.);
        assert!(
            (painted.x - track.x - start * track.width).abs() <= 0.5
                && (painted.width - width * track.width).abs() <= 0.5,
            "{painted:?} {track:?}"
        );
    }
}

fn live_recipe_with_wrapper(entry: &str, wrapper: &str) -> FretTester {
    let mut assets = MemoryAssetProvider::default();
    insert_live_recipe_game_sources(&mut assets, "main.fret");
    let source = match entry {
        "ResourceBar" => include_str!("../../../registries/recipes/hud/src/resource_bar.fret"),
        "WorldMarkerPool" => include_str!("../../../registries/recipes/hud/src/world_markers.fret"),
        "CompassBar" => include_str!("../../../registries/recipes/hud/src/compass_bar.fret"),
        "ThreatRing" => include_str!("../../../registries/recipes/hud/src/threat_ring.fret"),
        "DamageNumberPool" => {
            include_str!("../../../registries/recipes/hud/src/damage_numbers.fret")
        }
        "CombatFeed" => include_str!("../../../registries/recipes/hud/src/combat_feed.fret"),
        _ => unreachable!(),
    }
    .replace("@fret_ui/game/themes", "./game.fret")
    .replace("@fret_ui/game", "./game.fret");
    assets
        .insert(
            "src/recipe.fret",
            AssetBytes::Shared(source.into_bytes().into()),
        )
        .unwrap();
    assets
        .insert(
            "src/main.fret",
            AssetBytes::Shared(wrapper.as_bytes().to_vec().into()),
        )
        .unwrap();
    let uri = assets.package_roots().resolve("src/main.fret").unwrap();
    let LoadOutcome::Ready(blueprint) = AssetLoader::new(&mut assets, &mut Default::default())
        .with_custom_tags(GAME_TAGS)
        .load(&uri)
        .unwrap()
    else {
        panic!("recipe wrapper unavailable")
    };
    let mut ui = FretTester::mount_with_options(
        blueprint,
        "Main",
        SIZE,
        GAME_TAGS,
        DataStore::new(),
        MountOptions::default().with(|options| options.track_changes = true),
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    ui
}

#[test]
fn local_marker_arrows_keep_their_pose_through_projection_and_detach() {
    use fret_game::spatial::{WorldMarker, WorldMarkerPlacement};
    use fret_render::Rect;

    let wrapper = r#"@fret(1)
import { WorldMarkerPool } from "./recipe.fret"
export component Main() {
    col(size: .fill, pad: 32dp) {
        WorldMarkerPool(w: 200dp, h: 180dp, markers: [
            {id: 1u64, x: 180, y: 90, label: "East", offscreen: true},
            {id: 2u64, x: 20, y: 90, label: "West", offscreen: true},
            {id: 3u64, x: 100, y: 20, label: "North", offscreen: true},
            {id: 4u64, x: 100, y: 160, label: "South", offscreen: true},
        ])
    }
}"#;
    let matrix = [
        [1., 0., 0., 0.],
        [0., 1., 0., 0.],
        [0., 0., 1., 0.],
        [0., 0., 0., 1.],
    ];
    for scale in [1., 1.5] {
        let mut ui = live_recipe_with_wrapper("WorldMarkerPool", wrapper);
        ui.set_environment(
            SurfaceEnvironment::new(ViewportMetrics::new(SIZE.into()), 1.0, 1.0)
                .with_hud_scale(scale),
        );
        ui.pump(Duration::ZERO).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        let root = ui.tree.find_by_key(ui.root(), "hud-world-markers").unwrap();
        let pool = ui.tree.paint_bounds(root).unwrap();
        assert!(pool.x > 0. && pool.y > 0.);
        assert_eq!([pool.width, pool.height], [200. * scale, 180. * scale]);
        let viewport = Rect::new(0., 0., pool.width, pool.height);
        let safe = Rect::new(20. * scale, 20. * scale, 160. * scale, 140. * scale);
        let samples = [(1, 2., 0.), (2, -2., 0.), (3, 0., 2.), (4, 0., -2.)].map(|(id, x, y)| {
            WorldMarker::new(id, [x, y, 0.5]).project(&matrix, viewport, safe, None)
        });
        let check = |ui: &FretTester| {
            samples.map(|sample| {
                let sample = sample.unwrap();
                let WorldMarkerPlacement::Offscreen(edge) = sample.placement() else {
                    panic!("expected edge")
                };
                let pin = ui
                    .tree
                    .find_by_key(root, &format!("hud-marker-{}", sample.id() - 1))
                    .unwrap();
                let [glyph, label]: [_; 2] = ui.tree.children(pin).try_into().unwrap();
                let center = [pool.x + edge.position()[0], pool.y + edge.position()[1]];
                assert_eq!(text(ui, glyph), "→");
                assert_rendered_arrow(
                    ui,
                    pin,
                    center,
                    [edge.angle_rad().cos(), edge.angle_rad().sin()],
                );
                let rect = ui.tree.paint_bounds(label).unwrap();
                assert!(
                    pool.contains(rect.x, rect.y)
                        && pool.contains(rect.x + rect.width, rect.y + rect.height),
                    "{rect:?} outside {pool:?}"
                );
                rect
            })
        };
        let original = check(&ui);
        let mut mount = recipe_mount(&mut ui, "hud-world-markers");
        assert!(mount.project_world_markers(&mut ui.tree, &samples));
        ui.pump(Duration::ZERO).unwrap();
        check(&ui);
        assert!(mount.project_world_markers(&mut ui.tree, &[]));
        mount.detach(&mut ui.tree);
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(check(&ui), original);
    }
}

#[test]
fn resource_recipe_authored_preview_highlights_delta_span_in_ltr_and_rtl() {
    for (dir, current, preview, expected_start, expected_width) in [
        (Direction::Ltr, 0.7, 0.9, 0.7, 0.2),
        (Direction::Ltr, 0.7, 0.5, 0.5, 0.2),
        (Direction::Rtl, 0.7, 0.9, 0.1, 0.2),
        (Direction::Rtl, 0.7, 0.5, 0.3, 0.2),
    ] {
        let wrapper = format!(
            "@fret(1)\nimport {{ ResourceBar }} from \"./recipe.fret\"\nexport component Main() {{ ResourceBar(current: {current}, preview: {preview}, w: 200dp, backing: false) }}\n"
        );
        let mut ui = live_recipe_with_wrapper("ResourceBar", &wrapper);
        ui.tree.set_root_language(dir, None);
        ui.pump(Duration::ZERO).unwrap();
        let [current_node, preview_node] = ["current", "preview"].map(|key| {
            let mount = ui.mounted().unwrap();
            mount
                .live_nodes()
                .find(|&node| mount.part(node) == Some(key))
                .unwrap()
        });
        let full = ui.tree.bounds(current_node).unwrap();
        let box_rect = ui.tree.bounds(preview_node).unwrap();
        assert!((ui.tree.style(preview_node).unwrap().opacity - 0.45).abs() < 1e-3);
        let rel_x = (box_rect.x - full.x) / full.width;
        let rel_w = box_rect.width / full.width;
        assert!(
            (rel_x - expected_start).abs() <= 0.02 && (rel_w - expected_width).abs() <= 0.02,
            "dir={dir:?} current={current} preview={preview}: rel_x={rel_x}, rel_w={rel_w}, expected=({expected_start}, {expected_width}), full={full:?}, preview={box_rect:?}"
        );
    }
}

#[test]
fn authored_feed_also_displays_the_newest_six_events() {
    let ui = live_recipe_with_wrapper(
        "CombatFeed",
        r#"@fret(1)
import { CombatFeed } from "./recipe.fret"
export component Main() {
    CombatFeed(events: [
        { id: 1u64, text: "A" }, { id: 2u64, text: "B" }, { id: 3u64, text: "C" },
        { id: 4u64, text: "D" }, { id: 5u64, text: "E" }, { id: 6u64, text: "F" },
        { id: 7u64, text: "G" },
    ])
}"#,
    );
    let feed = ui.tree.find_by_key(ui.root(), "hud-combat-feed").unwrap();
    let events = ui
        .tree
        .children(feed)
        .iter()
        .map(|&id| text(&ui, ui.tree.children(id)[0]));
    assert!(events.eq(["B", "C", "D", "E", "F", "G"]));
}

#[test]
fn compass_rebind_restores_newly_visible_slot() {
    check_compass_rebind(true, false);
}

#[test]
fn compass_rebind_restores_newly_hidden_slot() {
    check_compass_rebind(false, true);
}

fn check_compass_rebind(before: bool, after: bool) {
    let source = r#"@fret(1)
extern hidden: Bool
export component Main() {
    game_compass_tape &tape(w: 240px, h: 12px) {
        frame &marker(item_key: 0u64, w: 8px, h: 12px, aria_hidden: hidden) as part slot
        frame &chrome(item_key: 1u64, w: 8px, h: 12px, a11y: .decorative) as part slot
        frame &visible(item_key: 2u64, a11y: .decorative, aria_hidden: false) as part slot
        frame &auto_slot(item_key: 3u64, aria_hidden: true, a11y: .auto) as part slot
    }
}"#;
    let mut store = DataStore::new();
    let path = store.path("hidden");
    assert!(store.set(path, before.into()));
    let mut ui = FretTester::mount_with_options(
        fret_data::blueprint::parse_blueprint_with_tags(source, GAME_TAGS).unwrap(),
        "Main",
        SIZE,
        GAME_TAGS,
        store,
        MountOptions::default().with(|options| options.track_changes = true),
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    ui.take_delta().unwrap();
    let marker = node(&ui, "marker");
    let chrome = node(&ui, "chrome");
    let visible = [node(&ui, "visible"), node(&ui, "auto_slot")];
    let occupant = ui.tree.occupant_id(marker).unwrap();
    let hidden = |ui: &FretTester, id| ui.tree.semantic_flags(id).contains(SemanticsFlags::HIDDEN);
    assert_eq!(hidden(&ui, marker), before);
    assert!(hidden(&ui, chrome));
    assert!(visible.iter().all(|&id| !hidden(&ui, id)));
    let mut mount = attach(&mut ui, "tape");
    assert!(ui.store.set(path, after.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.occupant_id(marker), Some(occupant));
    assert_eq!(hidden(&ui, marker), after);

    // Rebind with the controller's projection obscuring both authored flags.
    let sample = CompassTape::new(180.0, 0.0).unwrap().project(0.0, 0.0, 0.0);
    let markers = [if after { sample } else { None }, sample];
    assert!(mount.project_compass(&mut ui.tree, &markers));
    ui.sync_mount(|tree, store, mounted, delta| {
        assert!(delta.props_changed.contains(&marker));
        mount.sync(tree, store, mounted, &delta).unwrap();
    })
    .unwrap();
    assert!(mount.project_compass(&mut ui.tree, &markers));
    assert_eq!(hidden(&ui, marker), !after);
    assert!(!hidden(&ui, chrome));
    mount.detach(&mut ui.tree);
    assert_eq!(hidden(&ui, marker), after);
    assert!(hidden(&ui, chrome));
    assert!(visible.iter().all(|&id| !hidden(&ui, id)));
}

#[test]
fn compass_recycles_accesskit_slots_and_restores_authored_visibility() {
    let mut ui = live_recipe_with_wrapper(
        "CompassBar",
        r#"@fret(1)
import { CompassBar } from "./recipe.fret"
export component Main() {
    CompassBar(w: 200dp, marks: [
        { id: 1u64, glyph: "W", angle: -90deg },
        { id: 2u64, glyph: "S", angle: 180deg },
    ])
}"#,
    );
    let root = ui.root();
    let slots: [_; 8] = std::array::from_fn(|i| {
        ui.tree
            .find_by_key(root, &format!("hud-compass-{i}"))
            .unwrap()
    });
    let glyphs = slots.map(|id| ui.tree.children(id)[0]);
    assert_eq!(text(&ui, glyphs[2]), "◆");
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut layout = TextLayoutCache::new();
    let graft = GraftTarget::new(accesskit::TreeId::ROOT, 1.0);
    let mut consumer = None;
    let mut check = |ui: &FretTester, active: Option<usize>| {
        let previous = glyphs.map(|glyph| bridge.published_id(glyph));
        for update in bridge.update(&ui.tree, root, &mut layout, graft) {
            match &mut consumer {
                Some(tree) => {
                    Tree::update_and_process_changes(tree, update, &mut Changes::default())
                }
                None => consumer = Some(Tree::new(update, true)),
            }
        }
        for (index, glyph) in glyphs.iter().enumerate() {
            let state = consumer.as_ref().unwrap().state();
            let published = bridge
                .published_id(*glyph)
                .and_then(|id| state.node_by_tree_local_id(id, accesskit::TreeId::ROOT));
            assert_eq!(published.is_some(), active == Some(index), "slot {index}");
            if active != Some(index)
                && let Some(id) = previous[index]
            {
                assert!(
                    state
                        .node_by_tree_local_id(id, accesskit::TreeId::ROOT)
                        .is_none()
                );
            }
        }
    };
    check(&ui, Some(0));
    let mut mount = recipe_mount(&mut ui, "hud-compass");
    let tape = CompassTape::new(180.0, 0.0).unwrap();
    let west = ui.tree.paint_bounds(slots[0]).unwrap();
    assert!(mount.project_compass(&mut ui.tree, &[tape.project(0.0, -90.0, 0.0)]));
    assert_eq!(ui.tree.paint_bounds(slots[0]), Some(west));
    assert!(mount.project_compass(&mut ui.tree, &[tape.project(180.0, -90.0, 0.0)]));
    let east = ui.tree.paint_bounds(slots[0]).unwrap();
    assert_eq!(east.x - west.x, 200.0 - west.width);
    assert!(mount.project_compass(&mut ui.tree, &[]));
    check(&ui, None);
    assert!(mount.project_compass(&mut ui.tree, &[None, tape.project(180.0, 180.0, 0.0)]));
    check(&ui, Some(1));
    assert!(mount.project_compass(&mut ui.tree, &[None, None]));
    check(&ui, None);
    assert!(mount.project_compass(&mut ui.tree, &[None, tape.project(180.0, 180.0, 0.0)]));
    ui.with_mount(|tree, store, _, mounted| {
        mount
            .sync(
                tree,
                store,
                mounted,
                &MountDelta::default().with(|options| options.props_changed = slots.to_vec()),
            )
            .unwrap();
    })
    .unwrap();
    check(&ui, Some(1));
    mount.detach(&mut ui.tree);
    check(&ui, Some(0));
    assert_eq!(ui.tree.paint_bounds(slots[0]), Some(west));
    assert_eq!(ui.tree.style(slots[0]).unwrap().opacity, 1.0);
    assert_eq!(ui.tree.style(slots[1]).unwrap().opacity, 0.0);
}

#[test]
fn remaining_hud_recipes_attach_project_and_cancel_authored_transforms() {
    use fret_game::compass::{CompassEdge, CompassProjection, Elevation};

    // CompassBar: projects data-edge/data-elevation and cancels authored translation.
    let mut compass_ui = live_recipe_with_wrapper(
        "CompassBar",
        "@fret(1)\nimport { CompassBar } from \"./recipe.fret\"\nexport component Main() { CompassBar(marks: [{ id: 1u64, glyph: \"N\", angle: 45deg }], bearing: 0deg, w: 300dp) }\n",
    );
    let compass_mount = recipe_mount(&mut compass_ui, "hud-compass");
    let slot0 = compass_ui
        .tree
        .find_by_key(compass_ui.root(), "hud-compass-0")
        .unwrap();
    let sample = CompassProjection::new(0.0, -110.0, Some(CompassEdge::Left), Elevation::Above);
    assert!(compass_mount.project_compass(&mut compass_ui.tree, &[Some(sample)]));
    compass_ui.pump(Duration::ZERO).unwrap();
    assert_eq!(compass_ui.tree.state_attr(slot0, "data-edge"), Some("left"));
    assert_eq!(
        compass_ui.tree.state_attr(slot0, "data-elevation"),
        Some("above")
    );
    let tape = compass_ui
        .tree
        .bounds(
            compass_ui
                .tree
                .find_by_key(compass_ui.root(), "hud-compass")
                .unwrap(),
        )
        .unwrap();
    let painted = compass_ui.tree.paint_bounds(slot0).unwrap();
    assert!(
        (painted.x - tape.x).abs() <= 1.0,
        "painted={painted:?} tape={tape:?}"
    );

    // ThreatRing: cancels authored 45deg rotation (square AABB returns to unrotated width).
    let mut threat_ui = live_recipe_with_wrapper(
        "ThreatRing",
        "@fret(1)\nimport { ThreatRing } from \"./recipe.fret\"\nexport component Main() { ThreatRing(threats: [{ id: 1u64, angle: 45deg, severity: 0.8 }]) }\n",
    );
    let threat_mount = recipe_mount(&mut threat_ui, "hud-threat-ring");
    let mut ring = ThreatRing::new(4);
    assert_eq!(ring.record(FORWARD, 1.0, 1.5), Some(0));
    assert!(threat_mount.project_threats(&mut threat_ui.tree, &ring, FORWARD));
    threat_ui.pump(Duration::ZERO).unwrap();
    let tslot = threat_ui
        .tree
        .find_by_key(threat_ui.root(), "hud-threat-0")
        .unwrap();
    let t_bounds = threat_ui.tree.bounds(tslot).unwrap();
    let t_painted = threat_ui.tree.paint_bounds(tslot).unwrap();
    assert!(
        (t_painted.width - t_bounds.width).abs() <= 1.0
            && (t_painted.height - t_bounds.height).abs() <= 1.0,
        "painted={t_painted:?} bounds={t_bounds:?}"
    );

    // DamageNumberPool: cancels authored translation (t=0 offset is [0, 0]).
    let mut dmg_ui = live_recipe_with_wrapper(
        "DamageNumberPool",
        "@fret(1)\nimport { DamageNumberPool } from \"./recipe.fret\"\nexport component Main() { DamageNumberPool(values: [{ id: 1u64, value: \"99\", x: 120.0, y: 80.0 }]) }\n",
    );
    let dmg_mount = recipe_mount(&mut dmg_ui, "hud-damage-numbers");
    let mut pool = DamageNumberPool::new(4);
    pool.spawn(DamageNumberEvent::new(42.0, true), MOTION);
    assert!(dmg_mount.project_damage(&mut dmg_ui.tree, &pool));
    dmg_ui.pump(Duration::ZERO).unwrap();
    let dslot = dmg_ui
        .tree
        .find_by_key(dmg_ui.root(), "hud-damage-0")
        .unwrap();
    let d_bounds = dmg_ui.tree.bounds(dslot).unwrap();
    let d_painted = dmg_ui.tree.paint_bounds(dslot).unwrap();
    assert!(
        (d_painted.x - d_bounds.x).abs() <= 1.5 && (d_painted.y - d_bounds.y).abs() <= 1.5,
        "painted={d_painted:?} bounds={d_bounds:?}"
    );

    // CombatFeed: attaches to live recipe and projects entry.
    let mut feed_ui = live_recipe("CombatFeed");
    let feed_mount = recipe_mount(&mut feed_ui, "hud-combat-feed");
    let mut feed = CombatFeed::new(4, 0);
    assert!(feed.record(FeedLane::Regular, 1, "Hit for 12", 1, 2.0));
    let format = |entry: &fret_game::combat::FeedEntry<i32, &str>, buffer: &mut [u8; 64]| {
        let bytes = entry.payload().as_bytes();
        buffer[..bytes.len()].copy_from_slice(bytes);
        bytes.len()
    };
    assert!(feed_mount.project_combat_feed(&mut feed_ui.tree, &feed, FeedLane::Regular, format));
    feed_ui.pump(Duration::ZERO).unwrap();
    let root = feed_ui
        .tree
        .find_by_key(feed_ui.root(), "hud-combat-feed")
        .unwrap();
    let first = feed_ui.tree.children(root)[0];
    assert_eq!(feed_ui.tree.state_attr(first, "data-state"), Some("active"));
}
