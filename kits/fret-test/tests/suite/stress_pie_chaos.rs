#![cfg(not(target_arch = "wasm32"))]

use std::{
    num::NonZeroU32,
    sync::{Arc, Mutex},
};

use crate::{NOOP_GPU, PRIMARY_GPU, gpu_pool::GpuPool};
use fret_core::input::CaptureRequest;
use fret_core::{
    FocusMode, FocusOnPointer, FrameClockSample, InputEvent, KeyCode, KeyStroke, NodeId, NodeKind,
    NodeStyle, PointerButton, PointerId, TreeError, UiTree,
    behaviors::{Interaction, Layer, LayerKind},
    input::{Modifiers, PointerCapture},
    layout::{Direction, Length, Position, ViewportMetrics},
    observe::{CoreFrameStats, UiObserver},
    paint::{PaintCache, PaintOverlay, PaintOverlayContext},
    text::{Blob, TextLayoutCache, TextStyle},
};
use fret_data::{
    BlueprintDraft, DataStore, GpuSurfaceBounds, MountId, PathPrivacy, SandboxPolicy,
    frame::{SurfaceFrame, SurfaceFrameInput},
    parse_blueprint,
    patch::{EnvironmentScope, MountOptions},
    runtime::MountedBundle,
};
use fret_dockspace::{
    DockChromeState, SolvedSurface, TabLabelMeasurer, TabTextNodes,
    dockspace::{
        Axis, DefaultMetrics, DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, Dockspace,
        ItemId, LayoutDirection, LogicalRect, RootId, SurfaceId,
    },
};
use fret_game::{
    combat::{DamageNumberEvent, DamageNumberMotion, DamageNumberPool},
    mount::{GAME_TAGS, GameHudMount},
    spatial::WorldMarker,
};
use fret_graph::{
    JellyflowFretBridge,
    jellyflow::{
        CanvasEngine, CanvasPoint, CanvasProfile, CanvasSize, Edge, EdgeRoute, Graph, GraphStore,
        Node, NodeLod, ViewportTransform,
    },
};
use fret_render::{Color, DrawCmd, DrawList, Rect};

const SIZE: [f32; 2] = [900.0, 540.0];
const HZ: u64 = 120;
const DT: f32 = 1.0 / HZ as f32;
const VIEWPORT: ItemId = ItemId::const_new::<1>();
const GRAPH: ItemId = ItemId::const_new::<2>();
const MOUSE: PointerId = PointerId::Mouse;

fn dock(text: &mut TextLayoutCache) -> SolvedSurface {
    let surface = SurfaceId::const_new::<1>();
    let split = DockNode::split(
        Axis::Horizontal,
        [
            (DockNode::pane(VIEWPORT), 0.6),
            (DockNode::pane(GRAPH), 0.4),
        ],
    )
    .unwrap();
    let layout = DockLayout::new([DockSurface::new(
        surface,
        DockRoot::new(RootId::const_new::<1>(), split),
    )])
    .unwrap();
    let dock = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let mut labels = TabTextNodes::new();
    let style = TextStyle::default();
    let mut measurer = TabLabelMeasurer::new(
        text,
        &mut labels,
        style.resolve(Direction::Ltr, None, 13.0),
        1.0,
    );
    DockChromeState::new()
        .solve(
            &dock,
            surface,
            LogicalRect::new(0.0, 0.0, f64::from(SIZE[0]), f64::from(SIZE[1])).unwrap(),
            LayoutDirection::Ltr,
            &DefaultMetrics,
            &mut measurer,
        )
        .unwrap()
}

fn positioned(rect: Rect, style: &mut NodeStyle) {
    style.position = Position::Absolute;
    style.inset.left = Some(Length::Px(rect.x));
    style.inset.top = Length::Px(rect.y);
    style.width = Length::Px(rect.width);
    style.height = Length::Px(rect.height);
}

fn studio_hud(tree: &mut UiTree, store: &mut DataStore) -> MountedBundle {
    let (_, body) = include_str!("../../../fret-game/tests/fixtures/play_in_editor.fret")
        .split_once("\nextern ")
        .expect("Play in Editor fixture declarations");
    let source = format!(
        r#"@fret(1)
import {{ StatusBar, studio_dark, studio_light, studio_high_contrast }} from "@fret_ui/studio"
import {{ ObjectiveBanner, GameTokens, desktop, tv, hud_high_contrast }} from "@fret_ui/game"

extern {body}"#
    );
    let blueprint = crate::package_fixtures::fixture(&source);
    for (key, value) in [
        ("play.health.shield", 0.8.into()),
        ("play.objective", 0.25.into()),
        ("editor.status", "Helios Breach running".into()),
    ] {
        let path = store.path(key);
        assert!(store.set(path, value));
    }
    blueprint
        .compile(GAME_TAGS)
        .unwrap()
        .mount(
            tree,
            store,
            "PlayInEditor",
            MountOptions {
                track_changes: true,
                ..Default::default()
            },
        )
        .unwrap()
}

fn restricted_mod(
    tree: &mut UiTree,
    store: &mut DataStore,
    scene: NodeId,
    name: &str,
    source: &str,
) -> MountedBundle {
    let namespace = MountId(name.into());
    let mut policy = SandboxPolicy::for_mount(namespace.clone());
    policy.limits.max_overlays = 1;
    policy.limits.max_string_bytes = 64;
    policy.limits.gpu.max_backdrop_blurs = 0;
    policy.gpu_surface = Some(GpuSurfaceBounds {
        attachment_extent: [SIZE[0] as u32, SIZE[1] as u32],
        max_scale: 1.0,
        max_samples_per_pixel: NonZeroU32::MIN,
    });
    policy
        .allow_read("host.atlas.line")
        .allow_read("host.secret");
    let mount = BlueprintDraft::new(parse_blueprint(source).unwrap())
        .mount_with_options(
            tree,
            store,
            "Main",
            MountOptions {
                namespace: Some(namespace),
                environment: EnvironmentScope::Shared(scene),
                track_changes: true,
                ..Default::default()
            },
            &policy,
        )
        .unwrap();
    tree.append_child(scene, mount.root()).unwrap();
    mount
}

struct GraphPane {
    node: NodeId,
    bridge: JellyflowFretBridge,
    retained_calls: usize,
}
impl PaintOverlay for GraphPane {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (node == self.node).then_some(bounds)
    }
    fn paint(&mut self, _: &UiTree, context: PaintOverlayContext, list: &mut DrawList) {
        assert_eq!(context.opacity, 1.);
        self.bridge
            .update_frame(context.bounds, |_, _, _| {})
            .unwrap();
        self.bridge.record_sandwich(list, |_, frame, _| {
            assert_eq!(frame.foreground_nodes.len(), 2);
            assert_eq!(frame.edge_plan.resting_edges.len(), 1);
            if frame.foreground_nodes.iter().any(|n| n.shows_full_detail()) {
                self.retained_calls += 1;
            }
        });
    }
}

#[derive(Debug, Default)]
struct FrameWork(Mutex<CoreFrameStats>);

impl UiObserver for FrameWork {
    fn on_frame(&self, stats: CoreFrameStats) {
        *self.0.lock().unwrap() = stats;
    }
}

fn host_input(tree: &mut UiTree, scene: NodeId, event: InputEvent) -> bool {
    if let InputEvent::KeyDown {
        stroke,
        repeat: false,
    } = &event
        && stroke.key == KeyCode::Function(1)
        && stroke.modifiers
            == (Modifiers {
                shift: true,
                ..Default::default()
            })
        && tree.pointer_capture(MOUSE).is_some()
    {
        let _ = tree.dispatch_surface_pointer(
            scene,
            InputEvent::PointerCancel { id: MOUSE },
            Default::default(),
        );
        return true;
    }
    tree.dispatch(scene, event, Default::default()).consumed
}

#[test]
fn play_in_editor_contains_four_mods_and_renders_a_live_schematic_at_120hz() {
    run_play_in_editor(&NOOP_GPU);
}

#[test]
#[ignore = "requires a live GPU adapter on the host"]
fn play_in_editor_preserves_gpu_glyph_residency() {
    run_play_in_editor(&PRIMARY_GPU);
}

fn run_play_in_editor(pool: &GpuPool) {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut text = TextLayoutCache::new();
    text.register_font_blob(Blob::new(Arc::new(ttf_noto_sans::REGULAR)));
    let scene = tree.spawn(NodeKind::Box, NodeStyle::default());
    let dock = dock(&mut text);
    let dock_rect = |item| {
        let bounds = dock.placement(item).unwrap().layout_bounds;
        Rect::new(bounds.x, bounds.y, bounds.width, bounds.height)
    };
    let mut hud = studio_hud(&mut tree, &mut store);
    tree.append_child(scene, hud.root()).unwrap();
    let hud_rect = dock_rect(VIEWPORT);
    tree.node_mut(hud.root())
        .unwrap()
        .edit_style(|style| positioned(hud_rect, style))
        .unwrap();
    let hud_capture = tree
        .spawn_child(
            hud.root(),
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                positioned(Rect::new(8.0, 200.0, 80.0, 24.0), style);
                style.background = Color::WHITE;
                style.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    tree.set_focus_on_pointer(hud_capture, FocusOnPointer::KeepPrior);
    let editor_focus = hud
        .live_nodes()
        .find(|&node| hud.part(node) == Some("label"))
        .expect("Studio status label");
    tree.node_mut(editor_focus)
        .unwrap()
        .edit_style(|style| style.focus_mode = FocusMode::All)
        .unwrap();

    let graph_rect = dock_rect(GRAPH);
    let graph_mount=parse_blueprint(r#"@fret(1)
export component Main() { render_slot(key:"graph",size:.fill,hit: .opaque, focusable: true, a11y_label: "Graph") }
"#).unwrap().compile(&[]).unwrap().mount(&mut tree,&mut store,"Main",MountOptions{track_changes:true,..Default::default()}).unwrap();
    let graph_node = tree.find_by_key(graph_mount.root(), "graph").unwrap();
    tree.append_child(scene, graph_mount.root()).unwrap();
    tree.node_mut(graph_mount.root())
        .unwrap()
        .edit_style(|style| {
            style.w = None;
            style.h = None;
            positioned(graph_rect, style)
        })
        .unwrap();
    let mut gpu = SceneRenderer::new(pool);
    let mut document = Graph::new();
    let [a, b] = [("View", 18., 60.), ("Exposure", 194., 124.)].map(|(kind, x, y)| {
        document.add_node(
            Node::new(kind, CanvasPoint::new(x, y), ()).with_fixed_size(CanvasSize::new(92., 40.)),
        )
    });
    document.add_edge(Edge::between_nodes(a, b).with_route(EdgeRoute::shader_noodle()));
    let mut profile = CanvasProfile::shader_graph();
    profile.scene.overview_zoom = Some(0.4);
    profile.scene.compact_zoom = Some(0.7);
    let bridge = JellyflowFretBridge::mount(
        &mut tree,
        &graph_mount,
        graph_node,
        CanvasEngine::new(profile),
        GraphStore::new(document),
    )
    .unwrap();
    let mut graph = GraphPane {
        node: graph_node,
        bridge,
        retained_calls: 0,
    };

    let secret_path = store.path("host.secret");
    assert!(store.set_privacy(secret_path, PathPrivacy::Secret));
    let atlas_path = store.path("host.atlas.line");
    assert!(store.set(atlas_path, "Mod".into()));
    let mut fill = restricted_mod(
        &mut tree,
        &mut store,
        scene,
        "mod.fill",
        r#"@fret(1)

export component Main() {
    frame(key: "fill", w: 8px, h: 8px, bg: #f00)
}
"#,
    );
    let mut modal = restricted_mod(
        &mut tree,
        &mut store,
        scene,
        "mod.modal",
        r#"@fret(1)

export component Main() {
    frame(key: "host", w: 40px, h: 32px)
}
"#,
    );
    let mut atlas = restricted_mod(
        &mut tree,
        &mut store,
        scene,
        "mod.atlas",
        r#"@fret(1)

extern readonly atlas_line: String = "host.atlas.line"

export component Main() {
    text(atlas_line, key: "atlas", font_size: 13px)
}
"#,
    );
    let mut secret = restricted_mod(
        &mut tree,
        &mut store,
        scene,
        "mod.pipe",
        r#"@fret(1)

computed label: String = "Unknown"

export component Main() {
    text(label, key: "probe")
}
"#,
    );

    let fill_revision = parse_blueprint(
        r#"@fret(1)

export component Main() {
    frame(key: "fill", w: 900px, h: 540px, backdrop_blur: 36px)
}
"#,
    )
    .unwrap();
    let error = store
        .reload_mount_with(&mut tree, &mut fill, fill_revision, &mut ())
        .unwrap_err();
    assert!(
        error.to_string().to_lowercase().contains("backdrop"),
        "{error}"
    );
    assert_eq!(fill.gpu_admission_budget().offscreen_samples, 0);
    let secret_revision = parse_blueprint(
        r#"@fret(1)
extern readonly label: String = "host.secret"
export component Main() {
    text(label, key: "probe")
}
"#,
    )
    .unwrap();
    let error = store
        .reload_mount_with(&mut tree, &mut secret, secret_revision, &mut ())
        .unwrap_err();
    assert!(error.to_string().contains("secret"), "{error}");

    let modal_panel = || {
        NodeStyle::default().with(|style| {
            style.width = Length::Px(40.0);
            style.height = Length::Px(24.0);
            style.focus_mode = FocusMode::All;
        })
    };
    let panel = tree
        .spawn_child(modal.root(), NodeKind::Box, modal_panel())
        .unwrap();
    let extra = tree
        .spawn_child(modal.root(), NodeKind::Box, modal_panel())
        .unwrap();
    let mut paint = PaintCache::new();
    let mut draw = DrawList::new();
    let input = |frame| {
        SurfaceFrameInput::new(scene, ViewportMetrics::new(SIZE), 1.0, DT).with_clock(
            FrameClockSample {
                frame_epoch: frame,
                monotonic_ns: frame * 1_000_000_000 / HZ,
                dt_seconds: DT,
            },
        )
    };
    let mut mounts = [&mut hud, &mut fill, &mut modal, &mut atlas, &mut secret];
    let show = |tree: &mut UiTree,
                store: &mut DataStore,
                text: &mut TextLayoutCache,
                paint_cache: &mut PaintCache,
                draw_list: &mut DrawList,
                graph: &mut GraphPane,
                frame| {
        SurfaceFrame {
            tree,
            store,
            text,
            paint_cache,
            draw_list,
        }
        .finish(input(frame), |input, tree, text| {
            input.layout(tree, text);
            Some(graph)
        })
    };
    SurfaceFrame {
        tree: &mut tree,
        store: &mut store,
        text: &mut text,
        paint_cache: &mut paint,
        draw_list: &mut draw,
    }
    .step(
        input(0),
        mounts.iter_mut().map(|mount| &mut **mount),
        |_| {},
    )
    .unwrap();
    assert!(tree.set_focus_in(scene, editor_focus));
    assert!(
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            scene,
            Layer::new(panel, LayerKind::Modal)
        ))
        .is_ok()
    );
    assert_eq!(
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            scene,
            Layer::new(extra, LayerKind::Modal)
        )),
        Err(TreeError::MountOverlayLimit(1))
    );
    assert!(tree.can_interact_in(scene, hud_capture, Interaction::Activate));
    assert_eq!(tree.focused(), Some(editor_focus));
    show(
        &mut tree, &mut store, &mut text, &mut paint, &mut draw, &mut graph, 1,
    );
    assert_eq!(tree.bounds(graph_node), Some(graph_rect));
    assert_eq!(graph.retained_calls, 1);
    assert!(
        draw.commands()
            .iter()
            .any(|command| matches!(command, DrawCmd::GlyphRun { .. }))
    );
    if let Some(first) = gpu.prepare(&draw, &text) {
        assert_eq!(first.custom_materials, 0);
        assert!(first.glyph_instances > 0 && first.atlas_rasterizations > 0);
    }

    let capture_bounds = tree.visual_bounds(hud_capture).unwrap();
    let point = [
        capture_bounds.x + 0.5 * capture_bounds.width,
        capture_bounds.y + 0.5 * capture_bounds.height,
    ];
    assert_eq!(tree.hit_test(scene, point), Some(hud_capture));
    host_input(
        &mut tree,
        scene,
        InputEvent::PointerDown {
            id: MOUSE,
            button: PointerButton::Primary,
            point,
        },
    );
    assert_eq!(tree.focused(), Some(editor_focus));
    assert!(
        tree.capture_pointer(CaptureRequest::pointer(PointerCapture {
            id: MOUSE,
            button: PointerButton::Primary,
            target: hud_capture,
            pointer_lock: false,
            cancel_on_escape: false
        }))
    );
    host_input(
        &mut tree,
        scene,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Function(1), Modifiers::default()),
            repeat: false,
        },
    );
    assert_eq!(tree.pointer_capture(MOUSE).unwrap().target, hud_capture);
    assert!(host_input(
        &mut tree,
        scene,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::Function(1),
                Modifiers {
                    shift: true,
                    ..Default::default()
                }
            ),
            repeat: false
        }
    ));
    assert!(tree.pointer_capture(MOUSE).is_none());
    assert_eq!(tree.focused(), Some(editor_focus));
    assert!(tree.layers().contains(panel));

    let hud = &mounts[0];
    let damage_node = hud
        .live_nodes()
        .find(|&node| hud.tag(node) == Some("game_damage_numbers"))
        .expect("HUD damage numbers");
    let damage_slot = tree
        .children(damage_node)
        .iter()
        .copied()
        .find(|&node| hud.part(node) == Some("slot"))
        .expect("HUD damage slot");
    let damage = GameHudMount::attach(&mut tree, &store, hud, damage_node).unwrap();
    let initial_damage = tree.paint_bounds(damage_slot).unwrap();
    let atlas_node = tree.find_by_key(mounts[3].root(), "atlas").unwrap();
    let probe = tree.find_by_key(mounts[4].root(), "probe").unwrap();
    let resident_probe = tree.visual_bounds(probe).unwrap();
    assert!(resident_probe.width > 0.0);
    let work = Arc::new(FrameWork::default());
    tree.set_observer(Some(work.clone()));
    graph.bridge.set_viewport(
        &mut tree,
        ViewportTransform::new(CanvasPoint::default(), 0.34).unwrap(),
    );
    assert_eq!(graph.bridge.engine().lod(), NodeLod::Overview);

    let glyph_flood = (0x4e00..0x4e80)
        .filter_map(char::from_u32)
        .collect::<String>();
    let mut pool = DamageNumberPool::new(1);
    let mut warm = None;
    for frame in 2..=HZ + 1 {
        assert!(
            store.set(
                secret_path,
                if frame % 2 == 0 {
                    "x"
                } else {
                    "Ä ██████ a much longer secret label"
                }
                .into()
            )
        );
        assert!(store.set(atlas_path, glyph_flood[3 * (frame as usize % 16)..].into()));
        mounts[3].flush(&mut tree, &mut store).unwrap();
        mounts[4].flush(&mut tree, &mut store).unwrap();
        let marker = WorldMarker {
            id: 1,
            position: [(frame as f32 * 0.05).sin() * 0.5, 0.1, 0.5],
        };
        let view_projection = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let projected = marker
            .project(&view_projection, hud_rect, hud_rect, None)
            .unwrap();
        pool.tick(DT);
        pool.spawn_at_evicting(
            DamageNumberEvent {
                amount: 42.0,
                critical: true,
            },
            DamageNumberMotion {
                duration: 1.0,
                drift: [0.0, -8.0],
                arc_height: 0.0,
            },
            [
                projected.position()[0] - hud_rect.x,
                projected.position()[1] - hud_rect.y,
            ],
        )
        .unwrap();
        assert!(damage.project_damage(&mut tree, &pool));
        graph.bridge.set_viewport(
            &mut tree,
            ViewportTransform::new(CanvasPoint::new(frame as f32 * 0.125, 0.), 0.34).unwrap(),
        );
        assert!(
            show(
                &mut tree, &mut store, &mut text, &mut paint, &mut draw, &mut graph, frame
            )
            .repainted
        );
        assert_eq!(
            tree.visual_bounds(probe),
            Some(resident_probe),
            "frame {frame}: secret layout leakage"
        );
        assert_eq!(
            tree.text_content(atlas_node).map(|text| text.as_str()),
            Some("Mod")
        );
        assert_eq!(
            work.0.lock().unwrap().layout_passes,
            0,
            "frame {frame}: Taffy relayout"
        );
        assert_eq!(graph.retained_calls, 1, "schematic frame shaped detail");
        let plan = graph.bridge.frame().unwrap();
        let edge = &plan.edge_plan.resting_edges[0];
        assert!(
            plan.edge_plan
                .path(edge, graph.bridge.engine().view())
                .is_some()
        );
        assert_ne!(tree.paint_bounds(damage_slot), Some(initial_damage));
        if let Some(stats) = gpu.prepare(&draw, &text) {
            assert_eq!(stats.custom_materials, 0);
            if let Some(glyph_count) = warm {
                assert_eq!(stats.glyph_instances, glyph_count);
                assert_eq!(
                    (stats.atlas_rasterizations, stats.atlas_upload_bytes),
                    (0, 0),
                    "frame {frame}: warmed glyphs lost residency"
                );
            }
            warm = Some(stats.glyph_instances);
        }
    }
}

struct SceneRenderer {
    renderer: fret_wgpu::WgpuUiRenderer,
    state: Option<fret_wgpu::UiPassState>,
    queue: wgpu::Queue,
    target: fret_wgpu::PassTargetKey,
}

impl SceneRenderer {
    fn new(pool: &GpuPool) -> Self {
        let (adapter, device, queue) = pool.get();
        let renderer = fret_wgpu::WgpuUiRenderer::new(&device, &adapter).unwrap();
        let target = fret_wgpu::PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb);
        let state = (adapter.get_info().backend != wgpu::Backend::Noop)
            .then(|| renderer.create_pass_state());
        Self {
            renderer,
            state,
            queue,
            target,
        }
    }

    fn prepare(
        &mut self,
        draw: &DrawList,
        text: &TextLayoutCache,
    ) -> Option<fret_wgpu::FrameStats> {
        let state = self.state.as_mut()?;
        let stats = self
            .renderer
            .prepare_with_resolver(
                state,
                &self.queue,
                draw,
                self.target,
                fret_render::UiSurface::ScreenOverlay {
                    width: SIZE[0],
                    height: SIZE[1],
                    scale_factor: 1.0,
                },
                text,
            )
            .unwrap();
        self.queue.submit([]);
        Some(stats)
    }
}
