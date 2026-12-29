//! Downstream contracts exercised through public embedding APIs only.
#![cfg(not(target_arch = "wasm32"))]

use fret_core::{
    ActionId, ActiveInputDevice, InputEvent, NodeId, PointerButton, PointerId, SeatId, UiAction,
    UiTree,
    behaviors::{EditHistory, Layer, LayerKind, OpenPresentation},
    input::{CaptureRequest, DragKindId, DragPayload, PointerCapture, PointerPhase},
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, parse_blueprint,
    patch::{CompiledModule, mount_blueprint, patch_blueprint},
    runtime::MountedBundle,
};
use fret_host::session::HostedSurface;
use fret_render::{Rect, UiSurface};

#[path = "engine_embedding_contract/mods.rs"]
mod mods;

#[path = "engine_embedding_contract/documents.rs"]
mod documents;
#[cfg(feature = "backend-wgpu")]
#[path = "engine_embedding_contract/gpu.rs"]
mod gpu;

const IDENTITY: [[f32; 4]; 4] = [
    [1., 0., 0., 0.],
    [0., 1., 0., 0.],
    [0., 0., 1., 0.],
    [0., 0., 0., 1.],
];

const HUD: &str = r#"@fret(1)
export component Main() {
    row(w: 100vw, h: 100vh) {
        button &left(w: 1fr, h: .fill, bg: #ff0000)
        button &right(w: 1fr, h: .fill, bg: #00ff00)
    }
}"#;

fn compile(source: &str) -> std::sync::Arc<CompiledModule> {
    parse_blueprint(source).unwrap().compile(&[]).unwrap()
}

fn surface(
    module: &std::sync::Arc<CompiledModule>,
    size: [f32; 2],
) -> (HostedSurface, MountedBundle) {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = module
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let mut ui = HostedSurface::new(tree, store, Default::default(), mount.root());
    ui.step(
        fret_data::frame::SurfaceFrameInput::new(
            ui.root,
            fret_core::layout::ViewportMetrics::new(size),
            1.,
            0.,
        ),
        &mut TextLayoutCache::new(),
        [&mut mount],
    )
    .unwrap();
    (ui, mount)
}

fn confirm(ui: &mut HostedSurface, node: NodeId, seat: SeatId, action: ActionId) {
    ui.tree.set_click_action(node, Some(action));
    assert!(ui.tree.set_focus_for_seat(ui.root, seat, node));
    assert!(
        ui.tree
            .dispatch(
                ui.root,
                InputEvent::Confirm {
                    seat,
                    device: ActiveInputDevice::Gamepad
                },
                Default::default()
            )
            .consumed
    );
    assert!(
        matches!(ui.tree.pending_actions().last(), Some(UiAction::Trigger{action: a, seat: s, ..}) if *a == action && *s == seat)
    );
}

#[test]
fn concurrent_huds_studio_viewport_and_app_keep_geometry_and_routes_local() {
    let hud = compile(HUD);
    let studio = compile(
        "@fret(1)\nexport component Main() { viewport &scene(w: 100vw, h: 100vh, interactive: true); button &orbit }",
    );
    let app = compile("@fret(1)\nexport component Main() { button &save }");
    let mut panes = [
        surface(&hud, [1280., 720.]),
        surface(&hud, [1920., 1080.]),
        surface(&studio, [800., 600.]),
        surface(&app, [400., 300.]),
    ];
    for (i, width) in [640., 960.].into_iter().enumerate() {
        let (ui, m) = &panes[i];
        let right = ui.tree.bounds(m.named_node("right").unwrap()).unwrap();
        assert_eq!((right.x, right.width), (width, width));
    }
    let (ui, m) = &panes[2];
    assert_eq!(
        ui.tree
            .bounds(m.named_node("scene").unwrap())
            .unwrap()
            .width,
        800.
    );
    let panel = fret_core::WorldUiQuad::from_surface(UiSurface::WorldSpace3D {
        width: 800.,
        height: 600.,
        pixels_per_unit: 100.,
        raster_scale: 1.,
        model_matrix: IDENTITY,
    })
    .unwrap();
    let hit = panel
        .pick(
            fret_core::Ray3 {
                origin: [0., 0., 4.],
                dir: [0., 0., -1.],
            },
            None,
        )
        .unwrap();
    assert_eq!([hit.x, hit.y], [400., 300.]);
    let scene = m.named_node("scene").unwrap();
    assert!(ui.tree.bounds(scene).unwrap().contains(hit.x, hit.y));
    for (i, name) in ["left", "right", "orbit", "save"].into_iter().enumerate() {
        let (ui, m) = &mut panes[i];
        confirm(
            ui,
            m.named_node(name).unwrap(),
            SeatId::PRIMARY,
            ActionId(i as u32),
        );
        for (j, (other, _)) in panes.iter().enumerate() {
            assert_eq!(other.tree.pending_actions().len(), usize::from(j <= i));
            assert_eq!(other.tree.focused().is_some(), j <= i);
            if i != j {
                assert_ne!(panes[i].0.tree.id(), other.tree.id());
            }
        }
    }
    for (ui, _) in &mut panes {
        ui.tree.drain_actions().for_each(drop);
    }
    // The same physical x falls on opposite sides of the split. Also hit the
    // larger viewport outside the smaller one's extent.
    for (pane, point, name) in [
        (0, [800., 360.], "right"),
        (1, [800., 540.], "left"),
        (1, [1440., 900.], "right"),
    ] {
        let (ui, m) = &mut panes[pane];
        let node = m.named_node(name).unwrap();
        let expected = ActionId(20 + pane as u32);
        ui.tree.set_click_action(node, Some(expected));
        for phase in [
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            let response = ui.tree.dispatch(
                ui.root,
                phase.at(PointerId::Mouse, point),
                Default::default(),
            );
            assert_eq!(response.target, Some(node));
        }
        assert!(
            matches!(ui.tree.pending_actions(), [UiAction::Trigger { action, .. }] if *action == expected)
        );
        ui.tree.drain_actions().for_each(drop);
        assert!(
            panes
                .iter()
                .all(|(other, _)| other.tree.pending_actions().is_empty())
        );
    }
    let (ui, _) = &mut panes[2];
    for phase in [
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        let response = ui.tree.dispatch(
            ui.root,
            phase.at(PointerId::Mouse, [hit.x, hit.y]),
            Default::default(),
        );
        assert_eq!(response.target, Some(scene));
        assert_eq!(response.viewport_hit, Some((scene, [400., 300.])));
    }
}

#[test]
fn reload_retires_drag_capture_and_native_lock_before_late_release() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint("@fret(1)\nexport component Main() { frame &drag; viewport &camera }")
            .unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let root = mount.root();
    let drag = mount.named_node("drag").unwrap();
    let camera = mount.named_node("camera").unwrap();
    for (id, x, w) in [(root, 0., 100.), (drag, 0., 50.), (camera, 50., 50.)] {
        tree.node_mut(id)
            .unwrap()
            .set_bounds(Rect::new(x, 0., w, 40.))
            .unwrap();
    }
    tree.set_drag_source(drag, Some(DragPayload::new(DragKindId(1), 5)));
    let touch = PointerId::Touch(7);
    let button = PointerButton::Primary;
    for (phase, x) in [
        (PointerPhase::Down(button), 4.),
        (PointerPhase::Move([18., 0.]), 22.),
    ] {
        let _ = tree.dispatch(root, phase.at(touch, [x, 4.]), Default::default());
    }
    assert_eq!(tree.drag_session().unwrap().pointer(), touch);
    assert!(
        tree.capture_pointer(CaptureRequest::pointer(PointerCapture {
            id: PointerId::Mouse,
            target: camera,
            button,
            pointer_lock: true,
            cancel_on_escape: true
        }))
    );
    assert_eq!(tree.take_pointer_lock_request(), Some(true));
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mount,
        parse_blueprint("@fret(1)\nexport component Main() { button &replacement }").unwrap(),
    )
    .unwrap();
    assert!(tree.drag_session().is_none() && tree.drag_over().is_none());
    assert!(tree.kind(drag).is_none() && tree.kind(camera).is_none());
    assert_eq!(tree.take_pointer_lock_request(), Some(false));
    for id in [touch, PointerId::Mouse] {
        assert!(tree.pointer_capture(id).is_none());
        let _ = tree.dispatch(
            root,
            PointerPhase::Up(button).at(id, [12., 4.]),
            Default::default(),
        );
    }
    assert!(
        matches!(tree.pending_actions(), [UiAction::DragCancel { .. }]),
        "{:?}",
        tree.pending_actions()
    );
}

fn preedit(tree: &mut UiTree, root: NodeId, field: NodeId) {
    assert!(tree.set_focus_in(root, field));
    let _ = tree.dispatch(
        root,
        InputEvent::ImePreedit {
            text: "中文".into(),
            selection_utf16: Some(fret_core::Utf16Range::new(1, 2)),
        },
        Default::default(),
    );
    assert_eq!(tree.text_edit(field).unwrap().draft(), "中文");
}

#[test]
fn preedit_survives_compatible_reload_and_retires_with_its_owner() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let source = |field: &str, opacity: f32| {
        parse_blueprint(&format!(
            "@fret(1)\nexport component Main() {{ text_input &{field}(value: \"\", opacity: {opacity}); frame }}"
        ))
        .unwrap()
    };
    let mut m = mount_blueprint(&mut tree, &mut store, source("search", 1.), "Main", None).unwrap();
    let root = m.root();
    let old = m.named_node("search").unwrap();
    preedit(&mut tree, root, old);
    let check_ime = |tree: &UiTree| {
        assert_eq!(
            tree.marked_range_utf16(old),
            Some(fret_core::Utf16Range::new(0, 2))
        );
        assert_eq!(
            tree.selected_range_utf16(old),
            Some(fret_core::Utf16Range::new(1, 2))
        );
    };
    check_ime(&tree);
    patch_blueprint(&mut tree, &mut store, &mut m, source("search", 0.75)).unwrap();
    assert_eq!(tree.style(old).unwrap().opacity, 0.75);
    check_ime(&tree);
    assert_eq!(tree.focused(), Some(old));
    assert_eq!(tree.text_edit(old).unwrap().draft(), "中文");
    let stale = tree.capture_ime_commit(old).unwrap();
    patch_blueprint(&mut tree, &mut store, &mut m, source("next_field", 0.75)).unwrap();
    assert!(tree.kind(old).is_none() && tree.text_edit(old).is_none());
    assert_ne!(tree.focused(), Some(old));
    let next = m.named_node("next_field").unwrap();
    assert!(tree.set_focus_in(root, next));
    assert!(!tree.commit_ime_text(root, stale, "stale", fret_core::ChangeSource::Keyboard));
    let _ = tree.dispatch(
        root,
        InputEvent::ImePreedit {
            text: "ok".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    assert_eq!(tree.text_edit(next).unwrap().draft(), "ok");
    assert!(
        tree.dispatch(
            root,
            InputEvent::TextCommit("ok".into()),
            Default::default()
        )
        .consumed
    );
    assert_eq!(tree.text_edit(next).unwrap().draft(), "ok");
}
