#![forbid(unsafe_code)]

use fret_base::CONTROL_TAGS;
use fret_core::{
    NodeId, PointerButton, PointerId, PseudoState, SeatId, WakeDemand, input::PointerPhase,
};
use fret_core::{
    layout::ViewportMetrics,
    observe::{CoreFrameStats, UiObserver},
    paint::PaintCache,
};
use fret_data::frame::{SurfaceFrame, SurfaceFrameInput};
use fret_data::{
    DataStore, UiBlueprint,
    asset::{AssetProvider, AssetStatus},
    patch::{CompiledBundleOptions, CompiledModule},
    runtime::FretBundle,
};
use fret_game::{
    GAME_TAGS,
    combat::{Aura, AuraProjection, AuraStrip},
    inventory::{GridCell, InventoryGrid, InventoryPlacement},
    mount::{AuraTimerMount, CastProgressMount, GameHudMount},
    resource_bar::ResourceBarProjection,
};
use fret_render::DrawList;
use fret_test::{FretTester, measure_allocations};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

#[derive(Debug, Default)]
struct LayoutCount(AtomicUsize);
impl UiObserver for LayoutCount {
    fn on_frame(&self, stats: CoreFrameStats) {
        self.0.fetch_add(stats.layout_passes, Ordering::Relaxed);
    }
}

const SOURCE: &str = r#"@fret(1)
import "@fret_ui/game" as g
export component Scene() {
    state rejected: Bool = false
    col(w: 480dp, gap: 8dp) {
        g::CombatVitalsRoot() {
            g::CombatVitalsResource(label: "Guard", retained: true) { g::CombatVitalsTrack() }
        }
        g::CastBarRoot(key: "casting", spell: "Storm", progress: 0.25) {
            g::CastBarTrack(key: "cast")
        }
        g::AuraStripRoot(effects: [{ id: 7u64, label: "Fire", remaining_seconds: 12.0 }]) {
            fill badge(effect: aura) {
                g::AuraStripBadge(effect: aura) { g::AuraStripTimer(retained: true, key: "timer") }
            }
        }
        g::PartyFrameRoot(compact: true, members: [{ id: 1u64, name: "A", role_label: "Scout" }, { id: 2u64, name: "B", role_label: "Mage" }]) {
            fill member(member: ally) {
                g::PartyFrameMember(member: ally) { g::PartyFrameVitals(retained: true) }
            }
        }
        g::ItemSlotRoot(label: "Bolt", cooldown: 1.0, queued: true) {
            g::ItemSlotFace() {
                g::ItemSlotArt()
                g::ItemSlotCooldown(key: "cooldown")
                g::ItemSlotOverlay(key: "cue")
            }
        }
        g::InventoryGridTransfer(key: "pack", preview_target: 2u64, preview_rejected: rejected) {
            on preview(intent) => set rejected = intent.to == 2u64
            g::ItemSlotTransferTarget(key: "source", id: 1u64, label: "Bow")
            g::ItemSlotTransferTarget(key: "target", id: 2u64, label: "Sword")
        }
    }
}
"#;

fn mount(binary: bool) -> FretTester {
    mount_source(binary, SOURCE, DataStore::new())
}

fn mount_source(binary: bool, source: &str, store: DataStore) -> FretTester {
    let manifest = br#"[package]
name = "g1_fixture"
version = "1.0.0"
role = "app"
entry = "src/main.fret"
[dependencies]
"@fret_ui/game" = { path = "../game" }
"#;
    let mut files = vec![
        ("app/fret.toml".into(), manifest.to_vec()),
        ("app/src/main.fret".into(), source.as_bytes().to_vec()),
    ];
    let mut provider = fret_ui_assets::BuiltinAssetProvider::new();
    let game = provider
        .manifest()
        .packages
        .iter()
        .find(|pkg| pkg.package_id == "@fret_ui/game")
        .unwrap();
    for asset in &game.assets {
        let path = asset.uri.strip_prefix("@fret_ui/game/").unwrap();
        let AssetStatus::Ready { bytes, .. } = provider.fetch(&asset.uri) else {
            panic!("missing {path}")
        };
        files.push((format!("game/{path}"), bytes.as_ref().to_vec()));
    }
    let tags = [CONTROL_TAGS, GAME_TAGS].concat();
    let blueprint = UiBlueprint::from_package_files_with_tags("app", files, &tags).unwrap();
    let size = (640.0, 640.0);
    let mut ui = if binary {
        let compiled = blueprint.clone().compile(&tags).unwrap();
        // The v1 host binding table carries field names for typed transfer intents.
        let mut options = CompiledBundleOptions::default();
        options.bindings.externs = compiled
            .public_bundle_externs()
            .unwrap()
            .into_iter()
            .map(|(name, _, _)| name.into())
            .collect();
        for (id, ty) in &blueprint.host_types().unwrap().nominal {
            if compiled.binding_type(*id).unwrap().fields().is_some() {
                options.bindings.record_fields.insert(
                    *id,
                    ty.members
                        .iter()
                        .map(|(name, _)| name.to_string())
                        .collect(),
                );
            }
        }
        let bundle =
            FretBundle::from_fretb(compiled.fretb_bytes().unwrap(), &Default::default()).unwrap();
        let module =
            CompiledModule::from_verified_bundle_with_options(bundle, &tags, options).unwrap();
        FretTester::mount_compiled(module, "Scene", size, store, Default::default())
    } else {
        FretTester::mount_with_store(blueprint, "Scene", size, &tags, store)
    }
    .unwrap();
    settle(&mut ui);
    ui
}

fn settle(ui: &mut FretTester) {
    ui.pump_until_settled().unwrap();
    for _ in 0..2 {
        assert_eq!(
            ui.pump(Duration::from_millis(16)).unwrap().wake,
            WakeDemand::Parked
        );
    }
}

fn key(ui: &FretTester, name: &str) -> NodeId {
    ui.tree
        .find_by_key(ui.root(), name)
        .unwrap_or_else(|| panic!("missing {name}"))
}

fn resources(ui: &mut FretTester) -> Vec<(GameHudMount, NodeId)> {
    ui.with_mount(|tree, store, _, mount| {
        mount
            .live_nodes()
            .filter(|&node| mount.tag(node) == Some("game_resource_bar"))
            .map(|node| {
                let current = tree
                    .children(node)
                    .iter()
                    .copied()
                    .find(|&id| mount.part(id) == Some("current"))
                    .unwrap();
                (
                    GameHudMount::attach(tree, store, mount, node).unwrap(),
                    current,
                )
            })
            .collect()
    })
    .unwrap()
}

fn aura_strip() -> AuraStrip<u64> {
    let mut strip = AuraStrip::new(1, 2.0);
    strip.upsert(Aura {
        key: 7,
        priority: 1,
        remaining: Some(12.0),
    });
    strip
}

#[test]
fn retained_party_health_publishes_the_projected_value_without_stale_text() {
    use fret_a11y::{Accessibility, GraftTarget, accesskit};
    use fret_core::text::TextLayoutCache;

    for binary in [false, true] {
        let mut ui = mount_source(
            binary,
            r#"@fret(1)
import "@fret_ui/game" as g
export component Scene() {
    g::PartyFrameMember(member: { id: 1u64, name: "Pine", role_label: "Scout", health: 1.0 }) {
        g::PartyFrameVitals(retained: true)
    }
}"#,
            DataStore::new(),
        );
        let mut bars = resources(&mut ui);
        assert_eq!(bars.len(), 1);
        let (bar, fill) = bars.pop().unwrap();
        let node = ui.tree.parent(fill).unwrap();
        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        let mut text = TextLayoutCache::new();
        let graft = GraftTarget {
            tree_id: accesskit::TreeId::ROOT,
            scale: 1.0,
        };
        let _ = bridge.update(&ui.tree, ui.root(), &mut text, graft);
        let id = bridge.published_id(node).unwrap();
        let mut sample = ResourceBarProjection::default();
        // Pre-fill the bounded accessibility history while the bridge is subscribed.
        // The first wrap forces a snapshot. Subsequent updates must be incremental.
        for frame in 0..4096 {
            sample.current = if frame % 2 == 0 { 0.5 } else { 1.0 };
            assert!(bar.project_resource(&mut ui.tree, sample));
        }
        let _ = bridge.update(&ui.tree, ui.root(), &mut text, graft);
        for current in [0.75, 0.25] {
            sample.current = current;
            let (updated, allocations) =
                measure_allocations(|| bar.project_resource(&mut ui.tree, sample));
            assert!(updated);
            assert_eq!(allocations, 0);
            let updates = bridge.update(&ui.tree, ui.root(), &mut text, graft);
            let (_, meter) = updates
                .iter()
                .flat_map(|update| &update.nodes)
                .find(|(key, _)| *key == id)
                .unwrap();
            assert_eq!(meter.numeric_value(), Some(f64::from(current) * 100.0));
            assert!(
                meter.value().is_none_or(str::is_empty),
                "stale value {:?}",
                meter.value()
            );
        }
        settle(&mut ui);
    }
}

#[test]
fn recycled_parts_reject_the_entire_sample() {
    for binary in [false, true] {
        let mut ui = mount(binary);
        let timer = key(&ui, "timer");
        let sweep = key(&ui, "aura-sweep");
        let strip = aura_strip();
        let sample = strip.visible().next().unwrap();
        assert!(
            !AuraTimerMount::bind(&mut ui.tree, timer, 8)
                .unwrap()
                .project(&mut ui.tree, sample, 16.0)
        );
        let mut binding = AuraTimerMount::bind(&mut ui.tree, timer, 7).unwrap();
        assert!(binding.project(&mut ui.tree, sample, 16.0));
        let mut next = aura_strip();
        next.tick(9.5);
        let mut rebound = AuraTimerMount::bind(&mut ui.tree, timer, 7).unwrap();
        assert!(rebound.project(&mut ui.tree, next.visible().next().unwrap(), 10.0));
        assert_digits(&ui, [None, None, Some(2), Some(5)]);
        let mut stale = aura_strip();
        stale.tick(0.1);
        assert!(!binding.project(&mut ui.tree, stale.visible().next().unwrap(), 16.0));
        assert_digits(&ui, [None, None, Some(2), Some(5)]);
        assert_eq!(ui.tree.transform(sweep).unwrap().scale[0], 0.25);
        ui.tree.retire_occupant(sweep).unwrap();
        assert!(!rebound.project(&mut ui.tree, sample, 24.0));
        assert_eq!(ui.tree.transform(sweep).unwrap().scale[0], 0.25);
        let bars = resources(&mut ui);
        let (bar, current) = &bars[0];
        let root = ui.tree.parent(*current).unwrap();
        let shield = *ui.tree.children(root).last().unwrap();
        ui.tree.retire_occupant(shield).unwrap();
        assert!(!bar.project_resource(&mut ui.tree, ResourceBarProjection::default()));
        assert_eq!(ui.tree.style(shield).unwrap().opacity, 0.0);
    }
}

fn assert_digits(ui: &FretTester, expected: [Option<usize>; 4]) {
    assert_timer_digits(ui, key(ui, "timer"), expected);
}

fn assert_timer_digits(ui: &FretTester, timer: NodeId, expected: [Option<usize>; 4]) {
    let row = ui.tree.children(timer)[0];
    for (index, visible) in [0, 1, 2, 4].into_iter().zip(expected) {
        let column = ui.tree.children(row)[index];
        for (digit, &id) in ui.tree.children(column).iter().enumerate() {
            let opacity = if visible == Some(digit) { 1.0 } else { 0.0 };
            assert_eq!(ui.tree.style(id).unwrap().opacity, opacity);
        }
    }
}

fn replay(binary: bool, hz: u32, drag: bool) -> [f32; 6] {
    let mut ui = mount(binary);
    let dt = 1.0 / hz as f32;
    let bars = resources(&mut ui);
    assert_eq!(bars.len(), 3);
    let node = key(&ui, "timer");
    let mut timer = AuraTimerMount::bind(&mut ui.tree, node, 7).unwrap();
    let mut strip = aura_strip();
    let cast = ui.tree.children(key(&ui, "cast"))[0];
    let sweep = key(&ui, "aura-sweep");
    let cooldown = ui.tree.occupant_id(key(&ui, "cooldown")).unwrap();
    let cue = ui.tree.occupant_id(key(&ui, "cue")).unwrap();
    let casting = CastProgressMount::bind(&ui.tree, key(&ui, "casting"), cast)
        .expect("casting bar with a numeric range and a descendant fill");
    let source = key(&ui, "source");
    let target = key(&ui, "target");
    let center = |id| {
        let r = ui.tree.bounds(id).unwrap();
        [r.x + r.width * 0.5, r.y + r.height * 0.5]
    };
    let start = center(source);
    let end = center(target);
    if drag {
        ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, start));
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
        ui.dispatch(PointerPhase::Move([end[0] - start[0], 0.0]).at(PointerId::Mouse, end));
        ui.pump(Duration::from_secs_f32(dt)).unwrap();
    }
    let mut grid = InventoryGrid::new(3, 1).unwrap();
    let cell = |column| GridCell { row: 0, column };
    grid.set_item(1, InventoryPlacement::new(cell(0), [1, 1]))
        .unwrap();
    assert!(grid.pick(SeatId::PRIMARY));
    assert!(grid.set_cursor_for_seat(SeatId(1), cell(2)));
    // Use the same retained surface and renderer caches as the game mount budget.
    let mut text = std::mem::take(ui.text_cache());
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();
    let input = SurfaceFrameInput::new(ui.root(), ViewportMetrics::new([640., 640.]), 1.0, dt);
    let observer = Arc::new(LayoutCount::default());
    ui.tree.set_observer(Some(observer.clone()));
    let mut frame = |ui: &mut FretTester, i: u32, value: f32, strip: &mut AuraStrip<u64>| {
        let x = (i % 2) as f32;
        ui.tree.admit_anim_frame_requests(ui.root());
        if drag {
            ui.dispatch_raw(
                PointerPhase::Move([2.0 * x - 1.0, 0.0]).at(PointerId::Mouse, [end[0] + x, end[1]]),
            );
            assert!(ui.tree.pseudo_state(source).contains(PseudoState::DRAGGING));
            assert!(
                ui.tree
                    .pseudo_state(target)
                    .contains(PseudoState::DRAG_OVER | PseudoState::INVALID),
                "binary={binary}, hz={hz}, i={i}, state={:?}",
                ui.tree.pseudo_state(target)
            );
            let anchor = cell(i as usize % 2);
            grid.set_cursor_for_seat(SeatId::PRIMARY, anchor);
            assert_eq!(grid.preview().unwrap().placement.anchor, anchor);
            assert_eq!(grid.cursor_for_seat(SeatId(1)), cell(2));
        }
        for (j, (bar, _)) in bars.iter().enumerate() {
            let mut sample = ResourceBarProjection::default();
            sample.current = value * (0.5 + 0.1 * j as f32);
            sample.ghost_trail = sample.current + 0.15;
            sample.preview = sample.current + 0.05;
            sample.shield = value * 0.25;
            assert!(bar.project_resource(&mut ui.tree, sample));
        }
        strip.tick(dt);
        assert!(timer.project(&mut ui.tree, strip.visible().next().unwrap(), 16.0));
        assert!(casting.project(&mut ui.tree, value));
        assert!(cooldown.is_live_in(&ui.tree) && cue.is_live_in(&ui.tree));
        let mut transform = ui.tree.transform(cooldown.node).unwrap_or_default();
        transform.scale[0] = 1.0 - value * 0.75;
        ui.tree
            .node_mut(cooldown.node)
            .unwrap()
            .set_transform(transform)
            .unwrap();
        ui.tree
            .node_mut(cue.node)
            .unwrap()
            .set_opacity(0.5 + value * 0.5)
            .unwrap();
        SurfaceFrame {
            tree: &mut ui.tree,
            store: &mut ui.store,
            text: &mut text,
            paint_cache: &mut cache,
            draw_list: &mut list,
        }
        .finish(input, |input, tree, text| {
            input.layout(tree, text);
            None
        })
    };
    // Warm every prebound glyph in each position, including leading zero suppression.
    let mut warm = aura_strip();
    for i in 0..=10 {
        warm.upsert(Aura {
            key: 7,
            priority: 1,
            remaining: Some(((i % 10) as f32 * 111.1).max(0.02)),
        });
        frame(&mut ui, i, 0.4 + i as f32 * 0.01, &mut warm);
    }
    let nodes = [bars[0].1, bars[1].1, bars[2].1, cast, sweep, cooldown.node];
    let layout = nodes.map(|id| ui.tree.bounds(id).unwrap());
    observer.0.store(0, Ordering::Relaxed);
    let (_, allocations) = measure_allocations(|| {
        for i in 1..=hz {
            let result = frame(&mut ui, i, i as f32 / hz as f32, &mut strip);
            if !drag {
                assert_eq!(result.wake, WakeDemand::Parked);
            }
            assert!(result.repainted);
            assert_eq!(observer.0.load(Ordering::Relaxed), 0);
        }
    });
    assert_eq!(allocations, 0, "{hz} Hz, binary={binary}");
    assert_eq!(nodes.map(|id| ui.tree.bounds(id).unwrap()), layout);
    let result =
        nodes.map(|id| ui.tree.paint_bounds(id).unwrap().width / ui.tree.bounds(id).unwrap().width);
    let expected = [0.5, 0.6, 0.7, 1.0, 11.0 / 16.0, 0.25];
    for (got, want) in result.into_iter().zip(expected) {
        assert!((got - want).abs() < 0.001, "{got} vs {want}");
    }
    assert_eq!(timer.displayed_tenths(), Some(110));
    assert_digits(&ui, [None, Some(1), Some(1), Some(0)]);
    assert_eq!(ui.tree.style(cue.node).unwrap().opacity, 1.0);
    let semantics = ui.tree.authored_semantics(key(&ui, "casting")).unwrap();
    assert_eq!(semantics.numeric.unwrap().value, 100.0);
    *ui.text_cache() = text;
    if drag {
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, end));
    }
    settle(&mut ui);
    result
}

#[test]
fn source_and_fretb_hud_replay() {
    let endpoint = replay(false, 120, true);
    for (binary, hz) in [(false, 240), (true, 120), (true, 240)] {
        assert_eq!(endpoint, replay(binary, hz, true));
    }
}

#[test]
fn projection_only_parks_at_frame_end() {
    for binary in [false, true] {
        assert_eq!(replay(binary, 120, false), replay(binary, 240, false));
    }
}

#[test]
fn only_the_four_digit_retained_countdown_saturates() {
    let source = r#"@fret(1)
import "@fret_ui/game" as g
extern readonly seconds: Number
export component Scene() {
    g::AuraStripBadge(effect: { id: 7u64, label: "Fire", remaining_seconds: seconds }) {
        g::AuraStripTimer()
        g::AuraStripTimer(retained: true, key: "timer")
    }
}"#;
    for binary in [false, true] {
        let mut store = DataStore::new();
        let path = store.path("seconds");
        assert!(store.set(path, 1.0.into()));
        let mut ui = mount_source(binary, source, store);
        let node = key(&ui, "timer");
        let mut timer = AuraTimerMount::bind(&mut ui.tree, node, 7).unwrap();
        for (seconds, expected, caption) in [
            (1.25_f32, 12, "1.2"),
            (1.05, 10, "1.0"),
            (9.95, 99, "9.9"),
            (0.0, 0, "0.0"),
            (-1.0, 0, "0.0"),
            (999.9, 9999, "999.9"),
            (1000.0, 9999, "1000.0"),
            (1800.0, 9999, "1800.0"),
            // Invalid samples leave the previous finite display intact.
            (f32::NAN, 9999, "1800.0"),
        ] {
            let aura = Aura {
                key: 7,
                priority: 1,
                remaining: Some(seconds),
            };
            let sample = AuraProjection {
                aura: &aura,
                data_expiring: false,
            };
            assert_eq!(
                timer.project(&mut ui.tree, sample, 10.0),
                seconds.is_finite()
            );
            assert_eq!(timer.displayed_tenths(), Some(expected), "{seconds}");
            if seconds.is_finite() {
                assert!(ui.store.set(path, f64::from(seconds).into()));
                ui.pump(Duration::ZERO).unwrap();
            }
            let text = ui.tree.text_content(key(&ui, "aura-countdown")).unwrap();
            assert_eq!(text.as_str(), caption, "{seconds}");
            assert_digits(
                &ui,
                [1000, 100, 10, 1].map(|div| {
                    (div <= 10 || expected >= div).then_some(usize::from(expected / div % 10))
                }),
            );
        }
    }
}

const STRIPS: &str = r#"@fret(1)
import "@fret_ui/game" as g
extern readonly left: List<g::AuraEffect>
extern readonly right: List<g::AuraEffect>
component Strip(items: List<g::AuraEffect>, ...root: Props<Layout>) {
    g::AuraStripRoot(effects: items, ...root) {
        fill badge(effect: aura) {
            g::AuraStripBadge(effect: aura, key: aura.label) {
                g::AuraStripTimer(retained: true, key: "timer")
            }
        }
    }
}
export component Scene() {
    col(w: 480dp) {
        Strip(key: "left", items: left)
        Strip(key: "right", items: right)
    }
}"#;

fn effects(strip: &AuraStrip<u64>) -> fret_core::UiValue {
    strip.effects_value(|id| {
        (
            match id {
                7 => "Fire",
                8 => "Ice",
                _ => "Wind",
            },
            1,
        )
    })
}

fn live_timer(ui: &FretTester, strip: &str, name: &str) -> NodeId {
    let root = key(ui, strip);
    ui.tree
        .children(root)
        .iter()
        .copied()
        .filter(|&id| ui.tree.key(id) == Some(name))
        .filter_map(|id| ui.tree.find_by_key(id, "timer"))
        .find(|&id| !ui.tree.is_exiting_snapshot(id))
        .unwrap()
}

fn steady_timers(
    ui: &mut FretTester,
    mut lanes: [(AuraTimerMount<u64>, &mut AuraStrip<u64>); 2],
    hz: u32,
) {
    let mut text = std::mem::take(ui.text_cache());
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();
    let dt = 1.0 / hz as f32;
    let input = SurfaceFrameInput::new(ui.root(), ViewportMetrics::new([640., 640.]), 1.0, dt);
    let observer = Arc::new(LayoutCount::default());
    ui.tree.set_observer(Some(observer.clone()));
    let mut frame = |warm: Option<f32>| {
        ui.tree.admit_anim_frame_requests(ui.root());
        for (mount, strip) in &mut lanes {
            let glyphs;
            let sample = if let Some(seconds) = warm {
                glyphs = Aura {
                    key: 7,
                    priority: 0,
                    remaining: Some(seconds),
                };
                AuraProjection {
                    aura: &glyphs,
                    data_expiring: false,
                }
            } else {
                strip.tick(dt);
                strip.visible().next().unwrap()
            };
            assert!(mount.project(&mut ui.tree, sample, 16.0));
        }
        let result = SurfaceFrame {
            tree: &mut ui.tree,
            store: &mut ui.store,
            text: &mut text,
            paint_cache: &mut cache,
            draw_list: &mut list,
        }
        .finish(input, |input, tree, text| {
            input.layout(tree, text);
            None
        });
        assert_eq!(result.wake, WakeDemand::Parked);
        assert!(result.repainted);
    };
    // Structural edits invalidate the paint cache. Prime every glyph in both
    // strips before replaying the live clocks, including the leading blanks.
    for digit in 0..=10 {
        frame(Some((digit % 10) as f32 * 111.1));
    }
    observer.0.store(0, Ordering::Relaxed);
    let (_, allocations) = measure_allocations(|| {
        for _ in 0..hz {
            frame(None);
        }
    });
    assert_eq!(allocations, 0);
    assert_eq!(observer.0.load(Ordering::Relaxed), 0);
    *ui.text_cache() = text;
}

#[test]
fn strip_reorder_expiry_exit_and_fast_reentry_are_isolated() {
    for binary in [false, true] {
        let mut left = AuraStrip::new(2, 2.0);
        let mut right = aura_strip();
        right.tick(4.0);
        let aura = |key, priority, seconds| Aura {
            key,
            priority,
            remaining: Some(seconds),
        };
        left.upsert(aura(7, 2, 12.0));
        left.upsert(aura(8, 1, 0.5));
        left.upsert(aura(9, 0, 6.0));
        let mut store = DataStore::new();
        let path = store.path("left");
        let other = store.path("right");
        assert!(store.set(path, effects(&left)));
        assert!(store.set(other, effects(&right)));
        let mut ui = mount_source(binary, STRIPS, store);
        let old = live_timer(&ui, "left", "Fire");
        let peer = live_timer(&ui, "right", "Fire");
        let mut binding = AuraTimerMount::bind(&mut ui.tree, old, 7).unwrap();
        let mut independent = AuraTimerMount::bind(&mut ui.tree, peer, 7).unwrap();
        assert!(binding.project(&mut ui.tree, left.visible().next().unwrap(), 16.0));
        left.upsert(aura(8, 3, 0.5));
        assert!(ui.store.set(path, effects(&left)));
        settle(&mut ui);
        assert_eq!(old, live_timer(&ui, "left", "Fire"));
        assert!(
            ui.tree.bounds(live_timer(&ui, "left", "Ice")).unwrap().x
                < ui.tree.bounds(old).unwrap().x
        );
        left.tick(0.5);
        assert!(ui.store.set(path, effects(&left)));
        settle(&mut ui);
        assert!(
            ui.tree.bounds(live_timer(&ui, "left", "Wind")).unwrap().x
                > ui.tree.bounds(old).unwrap().x
        );
        let mut binding = AuraTimerMount::bind(&mut ui.tree, old, 7).unwrap();
        assert!(binding.project(&mut ui.tree, left.visible().next().unwrap(), 16.0));
        assert_timer_digits(&ui, old, [None, Some(1), Some(1), Some(5)]);
        assert!(left.remove(&7));
        assert!(ui.store.set(path, effects(&left)));
        ui.pump(Duration::from_millis(1)).unwrap();
        assert!(ui.tree.is_exiting_snapshot(old));
        assert!(AuraTimerMount::bind(&mut ui.tree, old, 7).is_none());
        let sample = right.visible().next().unwrap();
        assert!(!binding.project(&mut ui.tree, sample, 16.0));
        assert_timer_digits(&ui, old, [None, Some(1), Some(1), Some(5)]);
        assert_eq!(
            ui.tree.transform(ui.tree.children(old)[1]).unwrap().scale[0],
            11.5 / 16.0
        );
        left.upsert(aura(7, 4, 10.0));
        assert!(ui.store.set(path, effects(&left)));
        ui.pump(Duration::from_millis(1)).unwrap();
        let fresh = live_timer(&ui, "left", "Fire");
        // Keyed reversals may resume the original node with its authored styles.
        assert!(!ui.tree.is_exiting_snapshot(fresh));
        let mut renewed = AuraTimerMount::bind(&mut ui.tree, fresh, 7).unwrap();
        assert!(renewed.project(&mut ui.tree, left.visible().next().unwrap(), 16.0));
        assert!(independent.project(&mut ui.tree, sample, 16.0));
        assert!(!binding.project(&mut ui.tree, sample, 16.0));
        assert_timer_digits(&ui, fresh, [None, Some(1), Some(0), Some(0)]);
        assert_timer_digits(&ui, peer, [None, None, Some(8), Some(0)]);
        settle(&mut ui);
        assert!(old == fresh || ui.tree.kind(old).is_none());
        for hz in [120, 240] {
            let a = AuraTimerMount::bind(&mut ui.tree, fresh, 7).unwrap();
            let b = AuraTimerMount::bind(&mut ui.tree, peer, 7).unwrap();
            steady_timers(&mut ui, [(a, &mut left), (b, &mut right)], hz);
        }
    }
}
