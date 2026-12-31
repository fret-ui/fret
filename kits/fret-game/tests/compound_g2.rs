#![forbid(unsafe_code)]

use fret_base::CONTROL_TAGS;
use fret_core::{
    ActiveInputDevice, Direction, InputEvent, KeyCode, KeyStroke, NodeId, PointerButton, PointerId,
    SeatId, WakeDemand,
    input::PointerPhase,
    semantics::{AriaCurrent, SemanticsRole},
    text::TextContent,
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiBlueprint, UiValue,
    asset::{AssetProvider, AssetStatus},
    patch::{CompiledModule, MountOptions},
    runtime::FretBundle,
};
use fret_game::{
    prompts::{GamepadGlyphStyle, SeatBindingMap, UnifiedBinding},
    spatial::{MarkerRayDepth, WorldMarker, WorldMarkerPlacement},
};
use fret_render::Rect;
use fret_test::{FretTester, measure_allocations};
use std::{sync::Arc, time::Duration};

const B: SeatId = SeatId(1);
const STEP: Duration = Duration::from_nanos(8_333_333);

fn blueprint(source: &str) -> UiBlueprint {
    let manifest = br#"[package]
name = "tactical_test"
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
    UiBlueprint::from_package_files_with_tags("app", files, CONTROL_TAGS).unwrap()
}

fn replay(source: &str, seed: impl Fn() -> DataStore, run: impl Fn(&mut FretTester)) {
    replay_with(source, seed, None, run);
}

fn replay_with(
    source: &str,
    seed: impl Fn() -> DataStore,
    adapters: Option<fret_data::patch::VirtualAdapters>,
    run: impl Fn(&mut FretTester),
) {
    let options = || {
        MountOptions::default().with(|options| {
            options.virtual_adapters = adapters.clone();
            options.input_roles = vec![("player_two".into(), B)];
        })
    };
    let size = (1200., 900.);
    let blueprint = blueprint(source);
    let mut ui = FretTester::mount_with_options(
        blueprint.clone(),
        "Scene",
        size,
        CONTROL_TAGS,
        seed(),
        options(),
    )
    .unwrap();
    let bytes = ui
        .mounted()
        .unwrap()
        .module()
        .unwrap()
        .fretb_bytes()
        .unwrap();
    let bundle = FretBundle::from_fretb(bytes, &Default::default()).unwrap();
    // The image retains hashes. Supply the authored host keys and ABI field order.
    let mut cooked = fret_data::patch::CompiledBundleOptions::default();
    let bindings = &mut cooked.bindings;
    for (tag, names) in [
        ("extern", &mut bindings.externs),
        ("tokens", &mut bindings.token_schemas),
        ("action", &mut bindings.actions),
    ] {
        names.extend(
            blueprint
                .declarations(tag)
                .map(|node| node.arg(0).unwrap().as_str().unwrap().into()),
        );
    }
    for (id, ty) in &blueprint.host_types().unwrap().nominal {
        if ui
            .mounted()
            .unwrap()
            .module()
            .unwrap()
            .binding_type(*id)
            .unwrap()
            .fields()
            .is_some()
        {
            bindings.record_fields.insert(
                *id,
                ty.members()
                    .iter()
                    .map(|(name, _)| name.to_string())
                    .collect(),
            );
        }
    }
    let module =
        CompiledModule::from_verified_bundle_with_options(bundle, CONTROL_TAGS, cooked).unwrap();
    let mut binary = FretTester::mount_compiled(module, "Scene", size, seed(), options()).unwrap();
    for mounted in [&mut ui, &mut binary] {
        mounted.pump_until_settled().unwrap();
        mounted.tree.set_observer(None);
        run(mounted);
        idle(mounted);
    }
}

fn key(ui: &FretTester, name: &str) -> NodeId {
    ui.tree
        .find_by_key(ui.root(), name)
        .unwrap_or_else(|| panic!("missing {name}"))
}
fn text(ui: &FretTester, value: &str) -> NodeId {
    ui.tree
        .node_ids()
        .find(|&id| {
            ui.tree.is_painted(id)
                && matches!(ui.tree.text_content(id), Some(TextContent::Plain(s)) if s == value)
        })
        .unwrap_or_else(|| {
            panic!(
                "missing {value:?} {:?}",
                ui.tree
                    .node_ids()
                    .filter_map(|id| ui.tree.text_content(id))
                    .collect::<Vec<_>>()
            )
        })
}
fn current(ui: &FretTester, id: NodeId) -> bool {
    ui.tree
        .semantic_node(id)
        .unwrap()
        .properties
        .as_ref()
        .unwrap()
        .current
        == Some(AriaCurrent::True)
}
// Exercise the production frame path, including publication and retained paint.
// FretTester's diagnostic frame bookkeeping is outside the HUD budget.
struct Frames {
    text: fret_core::text::TextLayoutCache,
    cache: fret_core::paint::PaintCache,
    list: fret_render::DrawList,
    input: fret_data::frame::SurfaceFrameInput,
}
impl Frames {
    fn new(ui: &FretTester) -> Self {
        let mut text = fret_core::text::TextLayoutCache::new();
        let glyph = &ui.draw_list().glyphs()[0];
        text.register_font_blob(ui.glyph_font(glyph.key.font_id).unwrap().face.data.clone());
        Self {
            text,
            cache: fret_core::paint::PaintCache::new(),
            list: fret_render::DrawList::new(),
            input: fret_data::frame::SurfaceFrameInput::new(
                ui.root(),
                ui.viewport(),
                1.0,
                STEP.as_secs_f32(),
            ),
        }
    }
    fn step(&mut self, ui: &mut FretTester) -> fret_data::frame::SurfaceFrameResult {
        ui.with_mount(|tree, store, _, mount| {
            tree.admit_anim_frame_requests(self.input.root);
            mount.flush(tree, store).unwrap();
            fret_data::frame::SurfaceFrame {
                tree,
                store,
                text: &mut self.text,
                paint_cache: &mut self.cache,
                draw_list: &mut self.list,
            }
            .finish(self.input, |input, tree, text| {
                input.layout(tree, text);
                None
            })
        })
        .unwrap()
    }
}

fn idle(ui: &mut FretTester) {
    ui.pump_until_settled().unwrap();
    let mut frames = Frames::new(ui);
    frames.step(ui);
    frames.step(ui);
    let (_, count) = measure_allocations(|| {
        for _ in 0..120 {
            let frame = frames.step(ui);
            assert_eq!(frame.wake, WakeDemand::Parked);
            assert!(!frame.repainted);
        }
    });
    assert_eq!(count, 0, "parked frames");
}
fn press(ui: &mut FretTester, code: KeyCode) {
    let stroke = KeyStroke::logical(code, Default::default());
    ui.dispatch(InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    });
    ui.dispatch(InputEvent::KeyUp { stroke });
    ui.pump(Duration::ZERO).unwrap();
}

fn cancel(ui: &mut FretTester, seat: SeatId) {
    ui.dispatch(InputEvent::Cancel {
        seat,
        device: ActiveInputDevice::Gamepad,
    });
    ui.pump(STEP).unwrap();
}

fn confirm(ui: &mut FretTester, seat: SeatId) {
    for pressed in [true, false] {
        ui.dispatch(InputEvent::GamepadButton {
            seat,
            button: KeyCode::GamepadSouth,
            pressed,
            repeat: false,
        });
    }
    ui.pump(STEP).unwrap();
}

#[test]
fn local_pause_traps_only_its_seat_and_releases_input_before_fade_out() {
    replay(
        r#"@fret(1)
import "@fret_ui/game" as g
export component Scene() {
    state paused: Bool = false
    state ready: Bool = false
    row(size: .fill) {
        stack(w: 600dp, h: .fill) {
            g::PauseMenuShellRoot(open: paused) {
                on dismiss => set paused = false
                fill content {
                    g::HudButton(key: "open", label: "Pause", anchor: .center) { on press => set paused = true }
                }
                fill {
                    g::PauseMenuShellScrim() {
                        g::PauseMenuShellPanel() {
                            g::PauseMenuShellTitle()
                            g::PauseMenuShellActions() {
                                g::HudButton(key: "resume", label: "Resume") { on press => set paused = false }
                            }
                        }
                    }
                }
            }
        }
        stack(w: 600dp, h: .fill) @input_seat(.player_two) {
            g::HudButton(key: "other", label: ready ? "Ready" : "Join") { on press => set ready = !ready }
        }
    }
}"#,
        DataStore::new,
        |ui| {
            let root = ui.root();
            let open = key(ui, "open");
            let other = key(ui, "other");
            let rect = ui.tree.paint_bounds(open).unwrap();
            let point = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
            assert_eq!(ui.tree.hit_test(root, point), Some(open), "{rect:?}");
            assert!(ui.tree.navigate_focus_for_seat(root, B, other));
            assert!(ui.tree.navigate_focus_for_seat(root, SeatId::PRIMARY, open));
            press(ui, KeyCode::Enter);
            idle(ui);
            let modal = key(ui, "game-pause");
            let resume = key(ui, "resume");
            assert_eq!(
                ui.tree.semantic_node(modal).unwrap().role,
                SemanticsRole::Dialog
            );
            assert!(!ui.tree.navigate_focus_for_seat(root, B, resume));
            assert!(!ui.tree.can_interact_for_seat(
                root,
                B,
                resume,
                fret_core::behaviors::Interaction::Activate
            ));
            assert!(!ui.tree.sequential_focus_order(root, B).contains(&resume));
            // Even a seat whose default route points at this panel cannot cancel it.
            ui.tree.clear_focus_for_seat(B);
            assert!(
                ui.tree
                    .set_seat_default_scope(B, Some(key(ui, "game-pause-host")))
            );
            cancel(ui, B);
            assert!(ui.tree.drain_dismiss_attempts().next().is_none());
            assert!(ui.tree.opening_id(modal).is_some());
            ui.tree.set_seat_default_scope(B, None);
            assert!(ui.tree.navigate_focus_for_seat(root, B, other));
            for _ in 0..5 {
                press(ui, KeyCode::Tab);
                let focused = ui.tree.focused().unwrap();
                assert!(
                    std::iter::successors(Some(focused), |&id| ui.tree.parent(id))
                        .any(|id| id == modal)
                );
                assert_eq!(ui.tree.focused_for_seat(B), Some(other));
                if focused == resume {
                    break;
                }
            }
            assert_eq!(ui.tree.focused(), Some(resume));
            confirm(ui, B);
            assert!(ui.tree.opening_id(modal).is_some());
            assert!(ui.tree.drain_dismiss_attempts().next().is_none());
            text(ui, "Ready");
            assert_eq!(ui.tree.focused(), Some(resume));
            // Resume withdraws the modal while its last presentation fades out.
            press(ui, KeyCode::Enter);
            assert!(ui.tree.is_exiting_snapshot(modal));
            assert_eq!(ui.tree.focused(), Some(open));
            assert_eq!(ui.tree.focused_for_seat(B), Some(other));
            for node in [modal, resume] {
                let eligibility = ui.tree.eligibility(node);
                assert!(
                    !eligibility.is_pointer_hittable()
                        && !eligibility.is_focus_eligible()
                        && !eligibility.is_a11y_projected()
                );
            }
            assert_eq!(ui.tree.hit_test(root, point), Some(open));
            // Reopen before the departing snapshot completes, then outlive its deadline.
            press(ui, KeyCode::Enter);
            ui.pump(STEP).unwrap();
            let reopened = ui.tree.active_modal_for(root, open).unwrap().root;
            let opening = ui.tree.opening_id(reopened).unwrap();
            idle(ui);
            assert_eq!(ui.tree.opening_id(reopened), Some(opening));
            assert_ne!(ui.tree.hit_test(root, point), Some(open));
            assert!(
                ui.tree
                    .sequential_focus_order(root, SeatId::PRIMARY)
                    .contains(&key(ui, "resume"))
            );

            // Escape goes through host dismissal, which retires the layer directly.
            let modal = reopened;
            press(ui, KeyCode::Escape);
            let attempts: Vec<_> = ui.tree.drain_dismiss_attempts().collect();
            assert_eq!(attempts.len(), 1);
            assert_eq!(
                attempts[0].reason,
                fret_core::behaviors::DismissReason::Escape
            );
            assert_eq!(attempts[0].seat, SeatId::PRIMARY);
            assert!(ui.tree.resolve_dismiss_attempt(attempts[0], true));
            ui.pump(STEP).unwrap();
            assert_eq!(ui.tree.focused(), Some(open));
            assert_eq!(ui.tree.focused_for_seat(B), Some(other));
            assert_eq!(ui.tree.hit_test(root, point), Some(open));
            idle(ui);
            assert!(ui.tree.style(modal).is_none());
        },
    );
}

#[test]
fn active_flip_retains_units_and_hits_the_exact_endpoint_without_allocating() {
    replay(
        r#"@fret(1)
import { TurnUnit, TurnTimelineRoot } from "@fret_ui/game"
extern readonly swap: Bool
const a: TurnUnit = { id: 1u64, label: "Ash", faction: .Friendly }
const b: TurnUnit = { id: 2u64, label: "Beck", faction: .Enemy }
const before: List<TurnUnit> = [a,b]
const after: List<TurnUnit> = [b,a]
export component Scene() {
    TurnTimelineRoot(units: swap ? after : before, active: 1u64)
}"#,
        || {
            let mut store = DataStore::new();
            let swap = store.path("swap");
            let _ = store.set(swap, false.into());
            store
        },
        |ui| {
            let unit = ui.tree.parent(text(ui, "Now")).unwrap();
            assert!(current(ui, unit));
            let start = ui.tree.paint_bounds(unit).unwrap();
            let swap = ui.store.path("swap");
            let _ = ui.store.set(swap, true.into());
            ui.pump(Duration::ZERO).unwrap();
            let target = ui.tree.bounds(unit).unwrap();
            assert!(target.x > start.x);
            assert_eq!(ui.tree.parent(text(ui, "Now")), Some(unit));
            let mut frames = Frames::new(ui);
            frames.step(ui);
            frames.step(ui);
            ui.tree.track_layout_solves(true);
            let (_, count) = measure_allocations(|| {
                for _ in 0..22 {
                    let frame = frames.step(ui);
                    assert!(frame.repainted);
                    assert!(!frames.input.needs_layout(&ui.tree, &mut frames.text));
                    let x = ui.tree.paint_bounds(unit).unwrap().x;
                    assert!(
                        x > start.x && x < target.x,
                        "{start:?} -> {x} -> {target:?}"
                    );
                }
            });
            assert_eq!(ui.tree.layout_solve_count(), 0);
            assert_eq!(count, 0, "active FLIP");
            idle(ui);
            assert_eq!(ui.tree.paint_bounds(unit), Some(target));
            ui.tree.set_reduced_motion(true);
            let _ = ui.store.set(swap, false.into());
            ui.pump(Duration::ZERO).unwrap();
            assert_eq!(ui.tree.paint_bounds(unit), Some(start));
        },
    );
}

fn seed(fields: &[(&str, UiValue)]) -> DataStore {
    let mut store = DataStore::new();
    for (name, value) in fields {
        let path = store.path(name);
        let _ = store.set(path, value.clone());
    }
    store
}

#[test]
fn projection_updates_bearing_camera_and_occlusion_without_layout_or_allocations() {
    replay(
        r#"@fret(1)
import { WorldMarkerPinRoot, WorldMarkerPinGlyph, WorldMarkerPinLabel, WorldMarkerPinDistance, ObjectiveBannerRoot, ObjectiveBannerProgress } from "@fret_ui/game"
extern readonly angle: Angle
extern readonly hidden: Bool
extern readonly x: Number
extern readonly y: Number
extern readonly progress: Number
export component Scene() {
    stack(size: .fill) {
        WorldMarkerPinRoot(key: "pin", offscreen: true, bearing: angle, label: "North", distance: "60 m", occluded: hidden, transform: { x: x * 1dp, y: y * 1dp }) {
            WorldMarkerPinGlyph(key: "arrow")
            WorldMarkerPinLabel()
            WorldMarkerPinDistance()
        }
        ObjectiveBannerRoot(title: "Hold") { ObjectiveBannerProgress(progress: progress) }
    }
}"#,
        || {
            seed(&[
                ("angle", 0.0.into()),
                ("hidden", false.into()),
                ("x", 0.0.into()),
                ("y", 0.0.into()),
                ("progress", 0.0.into()),
            ])
        },
        |ui| {
            let pin = key(ui, "pin");
            let arrow = key(ui, "arrow");
            let [angle, hidden, x, y, progress] =
                ["angle", "hidden", "x", "y", "progress"].map(|name| ui.store.path(name));
            let viewport = Rect::new(0., 0., 1200., 900.);
            let safe = Rect::new(80., 100., 1040., 700.);
            let layout = ui.tree.bounds(pin).unwrap();
            let mut frames = Frames::new(ui);
            let mut sample = |ui: &mut FretTester, i: i32| {
                let theta = i as f32 * 0.025;
                let (sin, cos) = theta.sin_cos();
                let matrix = [
                    [1., 0., 0., 0.],
                    [0., 1., 0., 0.],
                    [0., 0., 1., 0.],
                    [2. * cos, -2. * sin, 0., 1.],
                ];
                let marker = WorldMarker {
                    id: 7,
                    position: [0., 0., 0.5],
                };
                let projection = marker
                    .project(
                        &matrix,
                        viewport,
                        safe,
                        Some(MarkerRayDepth {
                            marker_t: 5.,
                            scene_t: (i % 2 == 0).then_some(2.),
                        }),
                    )
                    .unwrap();
                let WorldMarkerPlacement::Offscreen(edge) = projection.placement else {
                    panic!()
                };
                let _ = ui.store.set(angle, UiValue::F64(edge.angle_rad.into()));
                let _ = ui.store.set(hidden, projection.occluded.into());
                let _ = ui.store.set(x, UiValue::F64(edge.position[0].into()));
                let _ = ui.store.set(y, UiValue::F64(edge.position[1].into()));
                let _ = ui.store.set(progress, UiValue::F64(f64::from(i) / 120.));
                let frame = frames.step(ui);
                assert!(frame.repainted);
                assert!(!frames.input.needs_layout(&ui.tree, &mut frames.text));
                assert_eq!(ui.tree.bounds(pin), Some(layout));
                let paint = ui.tree.paint_bounds(pin).unwrap();
                assert!((paint.x - layout.x - edge.position[0]).abs() < 0.01);
                assert!((paint.y - layout.y - edge.position[1]).abs() < 0.01);
                assert!(
                    (ui.tree.transform(arrow).unwrap().rotation - edge.angle_rad).abs() < 0.0001
                );
                assert_eq!(
                    ui.tree
                        .style(pin)
                        .unwrap()
                        .decoration
                        .is_some_and(|d| d.border_style == fret_render::BorderStyle::Dashed),
                    projection.occluded
                );
            };
            for i in 1..=120 {
                sample(ui, i);
            }
            ui.tree.track_layout_solves(true);
            let (_, count) = measure_allocations(|| {
                for i in 1..=120 {
                    sample(ui, i);
                }
            });
            assert_eq!(ui.tree.layout_solve_count(), 0);
            assert_eq!(
                count, 0,
                "camera + bearing + occlusion + objective progress"
            );
        },
    );
}

#[test]
fn prompt_publications_are_seat_local_and_reversible() {
    replay(
        r#"@fret(1)
import { PromptBinding, PromptDevice, PromptLegendRoot } from "@fret_ui/game"
extern readonly a: List<PromptBinding>
extern readonly b: List<PromptBinding>
extern readonly da: PromptDevice
extern readonly db: PromptDevice
export component Scene() {
    col(size: .fill) {
        PromptLegendRoot(key: "one", prompts: a, device: da)
        row(w: .fill) @input_seat(.player_two) { PromptLegendRoot(key: "two", prompts: b, device: db) }
    }
}"#,
        || {
            seed(&[
                ("a", UiValue::List(Arc::from([]))),
                ("b", UiValue::List(Arc::from([]))),
                ("da", UiValue::U64(0)),
                ("db", UiValue::U64(0)),
            ])
        },
        |ui| {
            let mut map = SeatBindingMap::new();
            map.set_bindings([UnifiedBinding::new(5u64, "Deploy", "E", "Y")
                .with_gamepad_override(GamepadGlyphStyle::PlayStation, "L1+△")]);
            map.set_seat_gamepad_style(
                &mut ui.tree,
                SeatId::PRIMARY,
                GamepadGlyphStyle::PlayStation,
            );
            map.set_seat_gamepad_style(&mut ui.tree, B, GamepadGlyphStyle::Generic);
            let [a, b, da, db] = ["a", "b", "da", "db"].map(|name| ui.store.path(name));
            let mut ids = None;
            for (seat, device, expected) in [
                (B, ActiveInputDevice::Keyboard, ["E", "E"]),
                (SeatId::PRIMARY, ActiveInputDevice::Gamepad, ["L1+△", "E"]),
                (B, ActiveInputDevice::Gamepad, ["L1+△", "North"]),
                (SeatId::PRIMARY, ActiveInputDevice::Keyboard, ["E", "North"]),
                (B, ActiveInputDevice::Keyboard, ["E", "E"]),
            ] {
                map.set_seat_device(&mut ui.tree, seat, device);
                for (owner, dev, prompts) in [(SeatId::PRIMARY, da, a), (B, db, b)] {
                    map.project_seat(&ui.tree, owner).publish_to_store(
                        &mut ui.store,
                        dev,
                        None,
                        Some(prompts),
                    );
                }
                ui.pump(STEP).unwrap();
                let nodes = ["one", "two"].map(|name| ui.tree.children(key(ui, name))[0]);
                assert_eq!(*ids.get_or_insert(nodes), nodes);
                for (id, glyph) in nodes.into_iter().zip(expected) {
                    let label = format!("{glyph} Deploy");
                    assert_eq!(
                        ui.tree.semantic_node(id).unwrap().label.as_deref(),
                        Some(label.as_str())
                    );
                    let cap = ui.tree.children(id)[0];
                    assert_eq!(
                        ui.mounted().unwrap().part(cap),
                        Some("game_prompt_legend_keycap")
                    );
                    assert!(
                        matches!(ui.tree.text_content(ui.tree.children(cap)[0]), Some(TextContent::Plain(s)) if s == glyph)
                    );
                }
            }
        },
    );
}

#[test]
fn aura_defaults_keep_the_sweep_and_distinguish_visible_and_announced_time() {
    replay(
        r#"@fret(1)
import "@fret_ui/game" as g
export component Scene() {
    col(w: 500dp) {
        frame(key: "reference", w: 3rem, h: 1dp)
        g::AuraStripRoot(key: "default", effects: [{id: 1u64, label: "Regen", remaining_seconds: 8.5}])
        g::AuraStripBadge(key: "override", effect: {id: 2u64, label: "Guard", remaining_seconds: 7.5}, accessible_seconds: 1.2)
        g::AuraStripRoot(key: "compact", compact: true, effects: [{id: 3u64, label: "Quick", remaining_seconds: 3.5}])
        g::AuraStrip(short_seconds: "s", seconds_label: "seconds", effects: [{id: 4u64, label: "Ward", remaining_seconds: 1800.0}])
    }
}"#,
        DataStore::new,
        |ui| {
            let width = ui.tree.bounds(key(ui, "reference")).unwrap().width;
            for (root, value) in [("default", "8.5"), ("override", "7.5")] {
                let badge = key(ui, root);
                let countdown = ui.tree.find_unique_by_key(badge, "aura-countdown").unwrap();
                assert_eq!(countdown, text(ui, value));
                let sweep = ui.tree.find_unique_by_key(badge, "aura-sweep").unwrap();
                assert!(ui.tree.is_painted(sweep));
                for id in [countdown, sweep, ui.tree.parent(countdown).unwrap()] {
                    assert_eq!(ui.tree.bounds(id).unwrap().width, width);
                }
            }
            text(ui, "Quick");
            assert!(
                ui.tree
                    .find_by_key(key(ui, "compact"), "aura-countdown")
                    .is_none()
            );
            text(ui, "1800.0 s");
            for (name, seconds) in [("Guard", "1.2"), ("Ward", "1800.0 seconds")] {
                assert!(
                    ui.tree
                        .node_ids()
                        .any(|id| ui
                            .tree
                            .semantic_node(id)
                            .is_some_and(|s| s.label.as_deref().is_some_and(|label| label
                                .contains(name)
                                && label.contains(seconds))))
                );
            }
        },
    );
}

#[test]
fn compact_cast_defaults_and_terminal_announcements_fit_the_track() {
    replay(
        r#"@fret(1)
import "@fret_ui/game" as g
export component Scene() {
    col(w: 240dp) {
        g::CastBarRoot(key: "cast", compact: true, remaining: "2.1 s", w: .fill)
        g::CastBar(compact: true, status: .Interrupted, interrupted_label: "Interrupted by another spell in the middle of casting")
        g::CastBar(compact: true, status: .Failed, failed_label: "Failed because there was no available target")
        g::CastBar(compact: true, status: .Completed, completed_label: "Completed casting the spell successfully")
    }
}"#,
        DataStore::new,
        |ui| {
            text(ui, "2.1 s");
            assert!(!ui.tree.node_ids().any(|id| ui.tree.is_painted(id)
                && ui.tree.text_content(id).is_some_and(|s| s.as_str() == "◆")));
            let track = *ui.tree.children(key(ui, "cast")).last().unwrap();
            assert_eq!(ui.tree.bounds(track).unwrap().height, 4.0);
            for label in [
                "Interrupted by another spell in the middle of casting",
                "Failed because there was no available target",
                "Completed casting the spell successfully",
            ] {
                let id = text(ui, label);
                let (tree, cache) = ui.tree_and_text_cache();
                assert_eq!(
                    tree.semantic_node(id).unwrap().live,
                    Some(fret_core::semantics::LiveRegion::Polite)
                );
                let parent = tree.bounds(tree.parent(id).unwrap()).unwrap();
                let bounds = tree.bounds(id).unwrap();
                assert!(
                    bounds.width > 0.0 && bounds.width <= parent.width * 0.6 + 1.0,
                    "{bounds:?} in {parent:?}"
                );
                assert!(cache.truncated_display_text(tree, id).is_some());
                assert_eq!(cache.semantic_lines(tree, id).count(), 1);
            }
        },
    );
}

#[test]
fn scoreboard_team_and_player_can_share_an_id() {
    replay(
        r#"@fret(1)
import "@fret_ui/game" as g
const teams: List<g::ScoreboardTeam> = [{id: 7u64, label: "Blue", faction: .Friendly, affiliation: "Allies", players: [{ id: 7u64, rank: 1, callsign: "Pine", kills: 1, deaths: 2, assists: 3, ping_ms: 24 }]}]
export component Scene() {
    col(size: .fill) {
        g::Scoreboard(key: "facade", teams: teams)
        g::ScoreboardRoot(key: "compound", teams: teams)
    }
}"#,
        DataStore::new,
        |ui| {
            let id = fret_core::value::NodeKey::Unsigned(7).encode();
            for root in ["facade", "compound"] {
                let table = key(ui, root);
                let player = ui.tree.find_unique_by_key(table, &id).unwrap();
                assert_eq!(ui.tree.find_by_key(table, &id), Some(player));
                assert!(ui.tree.children(player).iter().any(|&cell| {
                    ui.tree
                        .text_content(cell)
                        .is_some_and(|v| v.as_str() == "Pine")
                }));
            }
        },
    );
}

#[test]
fn custom_stat_cells_align_with_the_heading() {
    replay(
        r#"@fret(1)
import "@fret_ui/game" as g
const stat: g::StatDiff = { id: 8u64, label: "Armor", equipped: 2.0, candidate: 5.0 }
export component Scene() {
    g::StatDiffCardRoot(w: 556dp) {
        g::StatDiffCardHeading(equipped_label: "Worn")
        g::StatDiffCardRow(stat: stat) {
            g::StatDiffCardValue(readout: "2 kg")
            g::StatDiffCardValue(readout: "5 kg")
            g::StatDiffCardDelta(stat: stat)
        }
    }
}"#,
        DataStore::new,
        |ui| {
            let cells = |s| ui.tree.children(ui.tree.parent(text(ui, s)).unwrap());
            assert_eq!(
                ui.tree.node_foreground(text(ui, "2 kg")),
                ui.tree.node_foreground(text(ui, "Armor"))
            );
            let headers = cells("Worn");
            let values = cells("2 kg");
            assert_eq!(headers.len(), 4);
            assert_eq!(values.len(), 4);
            for (&header, &value) in headers.iter().zip(values) {
                let a = ui.tree.bounds(header).unwrap();
                let b = ui.tree.bounds(value).unwrap();
                assert_eq!((a.x, a.width), (b.x, b.width));
            }
        },
    );
}

#[test]
fn party_graphics_complement_localized_status_and_stay_decorative() {
    replay(
        r#"@fret(1)
import "@fret_ui/game" as g
export component Scene() {
    g::PartyFrame(leader_label: "Chef", downed_label: "Au sol", members: [{ id: 1u64, name: "Ash", role_label: "Mage", leader: true, downed: true }])
}"#,
        DataStore::new,
        |ui| {
            for label in ["Chef", "Au sol"] {
                text(ui, label);
            }
            for symbol in ["★", "×"] {
                let id = text(ui, symbol);
                assert!(!ui.tree.eligibility(id).is_a11y_projected());
            }
        },
    );
}

#[test]
fn compound_text_inherits_custom_typography_and_disabled_slot_ink() {
    replay(
        r##"@fret(1)
import "@fret_ui/game" as g
export component Scene() {
    col(w: 480dp) {
        g::CastBarRoot(key: "cast", spell: "Storm", font_size: 21dp, color: #ef1080)
        g::PartyFrameMember(key: "ally", member: {id: 1u64, name: "Finch", role_label: "Scout"}, font_size: 21dp, color: #ef1080)
        row(key: "stats", w: .fill, font_size: 21dp, color: #ef1080) { g::StatDiffCardValue(readout: "12 kg") }
        g::ItemSlotRoot(key: "slot", label: "Axe", font_size: 21dp, color: #ef1080)
        g::InventorySlotCard(key: "card", disabled: true, label: "Disabled bow", font_size: 21dp)
        g::InventorySlotCard(key: "ready", label: "Ready bow")
    }
}"##,
        DataStore::new,
        |ui| {
            let ink = |id| ui.tree.node_foreground(id);
            assert_ne!(ink(key(ui, "ready")), ink(key(ui, "card")));
            for (parent, label) in [
                ("cast", "Storm"),
                ("ally", "Finch"),
                ("stats", "12 kg"),
                ("slot", "Axe"),
                ("card", "Disabled bow"),
            ] {
                let ancestor = key(ui, parent);
                let child = text(ui, label);
                assert_eq!(
                    ui.tree.effective_font_size(child),
                    ui.tree.effective_font_size(ancestor),
                    "{parent}"
                );
                assert_eq!(ink(child), ink(ancestor), "{parent}");
            }
        },
    );
}

#[test]
fn tactical_rows_keep_identity_and_separate_numeric_direction_from_quality() {
    replay(
        r#"@fret(1)
import "@fret_ui/game" as g
extern readonly swap: Bool
const player: g::ScoreboardPlayer = {id: 10u64, rank: 1, callsign: "Pine", kills: 4, deaths: 1, assists: 2, ping_ms: 22}
const rival: g::ScoreboardPlayer = {id: 11u64, rank: 2, callsign: "Oak", kills: 2, deaths: 3, assists: 1, ping_ms: 35}
const high: g::DamageShare = {id: 20u64, label: "Mine", share: 1.4}
const low: g::DamageShare = {id: 21u64, label: "Fall", share: -0.3}
const gain: g::StatDiff = {id: 30u64, label: "Power", equipped: 2.0, candidate: 4.0}
const loss: g::StatDiff = {id: 31u64, label: "Range", equipped: 5.0, candidate: 4.0}
const time: g::StatDiff = {id: 32u64, label: "Time", equipped: 3.0, candidate: 1.0, lower_is_better: true}
const same: g::StatDiff = {id: 33u64, label: "Mass", equipped: 1.0, candidate: 0.951}
export component Scene() {
    col(size: .fill) {
        g::ScoreboardRoot(w: 350dp, local_player: 10u64, teams: [{id: 1u64, label: "Blue", affiliation: "Allies", faction: .Friendly, players: swap ? [rival,player] : [player,rival]}])
        g::DeathRecapRoot() { g::DeathRecapBreakdown(damage: swap ? [low,high] : [high,low]) }
        g::StatDiffCardRoot(stats: swap ? [same,time,loss,gain] : [gain,loss,time,same])
        g::ObjectiveBannerRoot(title: "Done", urgency: .Complete) {
            g::ObjectiveBannerHeading()
            g::ObjectiveBannerProgress(progress: 0.2)
        }
    }
}"#,
        || seed(&[("swap", false.into())]),
        |ui| {
            let labels = ["You · Pine", "Mine", "Power"];
            let ids = labels.map(|s| text(ui, s));
            let row = ui.tree.parent(ids[0]).unwrap();
            assert!(current(ui, row));
            assert!(
                ui.tree.bounds(text(ui, "4 / 1 / 2")).unwrap().y
                    > ui.tree.bounds(ids[0]).unwrap().y
            );
            let ink = |value| {
                ui.tree
                    .style(ui.tree.parent(text(ui, value)).unwrap())
                    .unwrap()
                    .text_color
            };
            assert_eq!(ink("▲ +2.0"), ink("▼ -2.0"));
            assert_ne!(ink("▼ -1.0"), ink("▼ -2.0"));
            assert_ne!(ink("0.0"), ink("▲ +2.0"));
            text(ui, "= Unchanged");
            text(ui, "100%");
            text(ui, "0%");
            let bar = ui
                .tree
                .node_ids()
                .filter_map(|id| ui.tree.semantic_node(id))
                .find(|s| s.role == SemanticsRole::ProgressIndicator)
                .unwrap();
            assert_eq!(bar.numeric.unwrap().value, 100.);
            let before = ids.map(|id| ui.tree.bounds(id).unwrap().y);
            let swap = ui.store.path("swap");
            let _ = ui.store.set(swap, true.into());
            ui.pump(STEP).unwrap();
            assert_eq!(ids, labels.map(|s| text(ui, s)));
            for (id, old) in ids.into_iter().zip(before) {
                assert!(ui.tree.bounds(id).unwrap().y > old);
            }
            assert!(current(ui, row));
        },
    );
}

#[test]
fn scoreboard_accepts_a_bounded_host_window_without_eager_expansion() {
    use fret_data::{
        ValueKey,
        patch::{KeyedVecAdapter, VirtualAdapters, VirtualRowSize},
    };
    let mut adapter = KeyedVecAdapter::new(
        1,
        (0..1000u64).collect(),
        VirtualRowSize::Fixed(32.),
        |&id| ValueKey::U64(1000 + id),
        |id| Some(format!("Pilot {id}").into()),
    );
    adapter.set_visible(0..5).unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rankings", adapter.snapshot().unwrap())
        .unwrap();
    replay_with(
        r#"@fret(1)
import { ScoreboardRoot, ScoreboardRow, ScoreboardCell } from "@fret_ui/game"
extern readonly rankings: VirtualAdapter<String>?
export component Scene() {
    ScoreboardRoot(h: 180dp, w: 520dp) {
        if let window = rankings {
            for name in @virtual(window, extent: 2rem, capacity: 12, overscan: 2) {
                ScoreboardRow(h: 2rem) { ScoreboardCell(label: name) }
            }
        }
    }
}"#,
        DataStore::new,
        Some(adapters),
        |ui| {
            let board = key(ui, "game-scoreboard");
            let mount = ui.mounted().unwrap();
            assert_eq!(mount.virtual_row_budget(board, "rankings"), Some((12, 2)));
            let count = ui.tree.node_ids().filter(|&id| {
                matches!(ui.tree.text_content(id), Some(TextContent::Plain(s)) if s.starts_with("Pilot "))
            }).count();
            assert!((5..=12).contains(&count), "mounted {count} rows");
            text(ui, "Pilot 0");
        },
    );
}

#[test]
fn two_pause_panels_open_and_dismiss_independently() {
    replay(
        r#"@fret(1)
import "@fret_ui/game" as g

component Pane(name: String, escape: Bool) {
    state paused: Bool = false
    g::PauseMenuShellRoot(open: paused, dismiss_on_escape: escape) {
        on dismiss => set paused = false
        fill content {
            g::HudButton(key: name, label: name) {
                on press => set paused = true
            }
        }
        fill {
            g::PauseMenuShellScrim() {
                g::PauseMenuShellPanel() {
                    g::HudButton(key: f"resume-{name}", label: f"Resume {name}") {
                        on press => set paused = false
                    }
                }
            }
        }
    }
}

export component Scene() {
    row(size: .fill) {
        stack(w: 600dp, h: .fill) {
            Pane(name: "Alpha", escape: false)
        }
        stack(w: 600dp, h: .fill) @input_seat(.player_two) {
            Pane(name: "Bravo", escape: true)
        }
    }
}"#,
        DataStore::new,
        |ui| {
            let root = ui.root();
            let [a, b] = ["Alpha", "Bravo"].map(|s| key(ui, s));
            assert!(ui.tree.navigate_focus_for_seat(root, B, b));
            assert!(ui.tree.navigate_focus_for_seat(root, SeatId::PRIMARY, a));
            press(ui, KeyCode::Enter);
            idle(ui);
            let left = ui.tree.active_modal_for(root, a).unwrap().root;
            let opening = ui.tree.opening_id(left).unwrap();
            for phase in [
                PointerPhase::Down(PointerButton::Primary),
                PointerPhase::Up(PointerButton::Primary),
            ] {
                ui.dispatch(phase.at(PointerId::Mouse, [12., 12.]));
            }
            ui.pump(STEP).unwrap();
            assert!(ui.tree.drain_dismiss_attempts().next().is_none());
            assert_eq!(ui.tree.opening_id(left), Some(opening));
            press(ui, KeyCode::Escape);
            assert!(ui.tree.drain_dismiss_attempts().next().is_none());
            assert_eq!(ui.tree.opening_id(left), Some(opening));
            confirm(ui, B);
            idle(ui);
            let right = ui.tree.active_modal_for(root, b).unwrap().root;
            assert_ne!(left, right);
            for (panel, seat, own, foreign) in [
                (left, SeatId::PRIMARY, "resume-Alpha", "resume-Bravo"),
                (right, B, "resume-Bravo", "resume-Alpha"),
            ] {
                assert_eq!(ui.tree.presentation_seat(panel).unwrap().seat, seat);
                assert!(
                    ui.tree
                        .sequential_focus_order(root, seat)
                        .contains(&key(ui, own))
                );
                assert!(
                    !ui.tree
                        .navigate_focus_for_seat(root, seat, key(ui, foreign))
                );
            }
            cancel(ui, B);
            let attempts: Vec<_> = ui.tree.drain_dismiss_attempts().collect();
            assert_eq!(attempts.len(), 1);
            assert_eq!(attempts[0].seat, B);
            assert!(ui.tree.resolve_dismiss_attempt(attempts[0], true));
            idle(ui);
            assert!(ui.tree.active_modal_for(root, b).is_none());
            assert_eq!(ui.tree.focused_for_seat(B), Some(b));
            assert_eq!(ui.tree.opening_id(left), Some(opening));
        },
    );
}

#[test]
fn nested_hud_parts_stay_out_of_switch_and_checkbox_anatomy() {
    replay(
        r#"@fret(1)
import "@fret_ui/game" as g

extern readonly extra: Bool

const burn: g::DamageShare = { id: 1u64, label: "Burn", share: 0.7 }

const frost: g::DamageShare = { id: 2u64, label: "Frost", share: 0.3 }

component RecapSwitch(inout checked: Bool = state(false)) wraps headless::Switch {
    col(key: "switch", w: 320dp, value <=>? checked, a11y_label: "Damage")
        @wire(headless::Switch::Trigger) as export part trigger: Skin<Paint> {
        row(key: "track", w: 40dp, h: 20dp) @wire(headless::Switch::Track) as export part track: Skin<Paint> {
            frame(key: "thumb", size: 16dp) @wire(headless::Switch::Thumb) as export part thumb: Skin<Paint>
        }
        g::DeathRecapBreakdown(damage: extra ? [burn, frost] : [burn])
    }
}

component LegendCheckbox(inout checked: Bool? = state(false)) wraps headless::Checkbox {
    col(key: "check", w: 320dp, value <=>? checked, a11y_label: "Hints")
        @wire(headless::Checkbox::Trigger) as export part trigger: Skin<Paint> {
        row(size: 20dp) @wire(headless::Checkbox::Indicator) as export part indicator: Skin<Paint> {
            frame(key: "mark", size: 12dp) @wire(headless::Checkbox::Glyph) as export part glyph: Skin<Paint>
        }
        g::PromptLegendRoot(prompts: [{ id: 1u64, keyboard: "E", action_label: "Deploy" }])
    }
}

export component Scene() {
    col(size: .fill) {
        RecapSwitch()
        LegendCheckbox()
    }
}"#,
        || seed(&[("extra", true.into())]),
        |ui| {
            let extra = ui.store.path("extra");
            let track = key(ui, "track");
            let mark = key(ui, "mark");
            let cap = ui.tree.parent(text(ui, "E")).unwrap();
            for (more, expected) in [(true, "checked"), (false, "unchecked"), (true, "checked")] {
                let _ = ui.store.set(extra, more.into());
                ui.pump(STEP).unwrap();
                let mount = ui.mounted().unwrap();
                let parts = |name: &str| {
                    ui.tree
                        .node_ids()
                        .filter(|&id| mount.part(id) == Some(name))
                        .collect::<Vec<_>>()
                };
                assert_eq!(parts("track"), [track]);
                assert_eq!(
                    parts("game_death_recap_meter").len(),
                    if more { 2 } else { 1 }
                );
                assert_eq!(parts("glyph"), [mark]);
                assert_eq!(parts("game_prompt_legend_keycap"), [cap]);
                for name in ["switch", "check"] {
                    assert!(ui.tree.navigate_focus_for_seat(
                        ui.root(),
                        SeatId::PRIMARY,
                        key(ui, name)
                    ));
                    press(ui, KeyCode::Space);
                }
                assert_eq!(
                    ui.tree.state_attr(key(ui, "thumb"), "data-state"),
                    Some(if expected == "checked" { "on" } else { "off" })
                );
                assert_eq!(ui.tree.state_attr(mark, "data-state"), Some(expected));
                assert_eq!(ui.tree.state_attr(cap, "data-state"), None);
                assert_eq!(ui.tree.state_attr(text(ui, "E"), "data-state"), None);
            }
        },
    );
}

#[test]
fn narrow_scoreboard_wraps_complete_records_and_localized_headers_at_double_scale() {
    replay(
        r#"@fret(1)
import "@fret_ui/game" as g

const team: g::ScoreboardTeam = {
    id: 1u64,
    label: "Blue",
    affiliation: "Allies",
    faction: .Friendly,
    players: [
        { id: 2u64, rank: 1, callsign: "Oak", kills: 128, deaths: 48, assists: 57, ping_ms: 123 },
    ],
}

export component Scene() {
    g::ScoreboardRoot(w: .fill) {
        g::ScoreboardHeading(h: .fit) {
            g::ScoreboardRow(header: true) {
                g::ScoreboardCell(label: "Rang", column: .Rank)
                g::ScoreboardCell(label: "Rufzeichen")
                g::ScoreboardCell(label: "Abschüsse / Tode / Vorlagen", column: .Record)
                g::ScoreboardCell(label: "Latenz (ms)", column: .Ping)
            }
        }
        g::ScoreboardTeamSection(team: team, h: .fit)
    }
}"#,
        DataStore::new,
        |ui| {
            let viewport = fret_core::layout::ViewportMetrics::new([320., 900.]);
            ui.set_environment(SurfaceEnvironment::new(viewport, 1., 1.).with_font_scale(2.));
            ui.pump_until_settled().unwrap();
            assert_eq!(
                ui.tree.bounds(key(ui, "game-scoreboard")).unwrap().width,
                320.
            );
            for s in [
                "128 / 48 / 57",
                "123",
                "Abschüsse / Tode / Vorlagen",
                "Latenz (ms)",
            ] {
                let id = text(ui, s);
                let (tree, cache) = ui.tree_and_text_cache();
                let bounds = tree.paint_bounds(id).unwrap();
                assert!(bounds.x >= 0. && bounds.x + bounds.width <= 321.);
                assert_eq!(cache.truncated_display_text(tree, id), None, "{s}");
                let lines: Vec<_> = cache.semantic_lines(tree, id).collect();
                assert_eq!(lines.last().unwrap().0.end, s.len());
                assert!(
                    lines.iter().all(|(_, r)| r.x >= -1.
                        && r.x + r.width <= bounds.width + 1.
                        && r.y + r.height <= bounds.height + 1.),
                    "{s} {lines:?} in {bounds:?}"
                );
                if s.starts_with("Absch") {
                    assert!(lines.len() > 1);
                }
            }
        },
    );
}

#[test]
fn local_direction_changes_move_labels_but_keep_telemetry_ltr() {
    replay(
        r#"@fret(1)
import "@fret_ui/game" as g

extern readonly reverse: Bool

export component Scene() {
    col(size: .fill, direction: reverse ? .rtl : .ltr) {
        g::ScoreboardRoot(
            teams: [
                {
                    id: 1u64,
                    label: "Blue",
                    affiliation: "Allies",
                    faction: .Friendly,
                    players: [
                        {
                            id: 2u64,
                            rank: 1,
                            callsign: "Pine",
                            kills: 4,
                            deaths: 1,
                            assists: 2,
                            ping_ms: 22,
                        },
                    ],
                },
            ],
        )
        g::StatDiffCardRoot(
            stats: [{ id: 3u64, label: "Range", equipped: 7.0, candidate: 9.0, unit: " m" }],
        )
    }
}"#,
        || seed(&[("reverse", false.into())]),
        |ui| {
            let reverse = ui.store.path("reverse");
            let names = ["Pine", "Equipped", "Range", "Ping (ms)"];
            let ids = names.map(|s| text(ui, s));
            for (outer, local) in [
                (Direction::Ltr, Direction::Rtl),
                (Direction::Rtl, Direction::Ltr),
                (Direction::Rtl, Direction::Rtl),
                (Direction::Ltr, Direction::Ltr),
            ] {
                ui.store.set_system_locale(Some("en-US"), outer);
                let _ = ui.store.set(reverse, (local == Direction::Rtl).into());
                ui.pump_until_settled().unwrap();
                assert_eq!(ui.tree.root_direction(), outer);
                for (name, id) in names.into_iter().zip(ids) {
                    assert_eq!(text(ui, name), id);
                    assert_eq!(ui.tree.resolved_layout_direction(id), local, "{name}");
                }
                for s in ["4 / 1 / 2", "22", "▲ +2.0 m"] {
                    assert_eq!(
                        ui.tree.resolved_layout_direction(text(ui, s)),
                        Direction::Ltr,
                        "{s}"
                    );
                }
            }
        },
    );
}

#[test]
fn compact_objective_caps_title_and_status_in_a_short_viewport() {
    replay(
        r#"@fret(1)
import "@fret_ui/game" as g

export component Scene() {
    g::ObjectiveBannerRoot(
        compact: true,
        title: "Protect the northern crossing until the reinforcements arrive at the relay station",
        urgent_label: "Immediate action needed",
        urgency: .Urgent,
    ) {
        g::ObjectiveBannerHeading(key: "heading")
        g::ObjectiveBannerProgress(progress: 0.4)
    }
}"#,
        DataStore::new,
        |ui| {
            for (height, limit) in [(720., 36.), (240., 29.)] {
                ui.set_viewport(fret_core::layout::ViewportMetrics::new([320., height]));
                ui.pump_until_settled().unwrap();
                let heading = ui.tree.bounds(key(ui, "heading")).unwrap();
                let status = ui.tree.bounds(text(ui, "Immediate action needed")).unwrap();
                assert!(heading.height <= limit + 1., "{heading:?}");
                assert!(status.width <= heading.width * 0.4 + 1., "{status:?}");
                let banner = ui.tree.bounds(key(ui, "game-objective")).unwrap();
                assert!(banner.height <= limit + 18., "{banner:?}");
            }
        },
    );
}
