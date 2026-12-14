use fret_core::layout::ViewportMetrics;
use fret_core::text::TextLayoutCache;
use fret_core::{InputEvent, NodeKind, NodeStyle, PointerId, UiTree};
use fret_data::frame::SurfaceFrameInput;

use super::helpers::{SURFACE, external_widget};
use crate::session::{ClipboardService, driver::drain_actions};

#[test]
fn f12_is_opt_in_and_closing_the_inspector_restores_the_application_observer() {
    use fret_core::input::{KeyCode, KeyStroke};
    use fret_core::observe::{CoreFrameStats, UiObserver};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct Observer(Arc<AtomicUsize>);
    impl UiObserver for Observer {
        fn on_frame(&self, _: CoreFrameStats) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    let (mut ui, mut app, input) = external_widget();
    let mut text = TextLayoutCache::new();
    text.register_font_bytes(ttf_noto_sans::REGULAR);
    let frames = Arc::new(AtomicUsize::new(0));
    let observer: Arc<dyn UiObserver> = Arc::new(Observer(frames.clone()));
    ui.tree.set_observer(Some(observer.clone()));
    let key = |repeat| InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Function(12), Default::default()),
        repeat,
    };
    assert!(
        !ui.inspector_input(SURFACE, &mut app, false, Default::default(), &key(false))
            .unwrap()
    );
    assert_eq!(ui.tree.surface_layers(ui.root).count(), 0);
    assert!(
        ui.inspector_input(SURFACE, &mut app, true, Default::default(), &key(false))
            .unwrap()
    );
    assert!(ui.inspector.is_open());
    assert!(
        ui.inspector_input(SURFACE, &mut app, true, Default::default(), &key(true))
            .unwrap()
    );
    assert!(ui.inspector.is_open());
    let _ = ui
        .step_with_app(SURFACE, input, &mut text, &mut app)
        .unwrap();
    assert_eq!(frames.load(Ordering::Relaxed), 1);
    assert!(
        ui.inspector_input(SURFACE, &mut app, true, Default::default(), &key(false))
            .unwrap()
    );
    assert_eq!(ui.tree.surface_layers(ui.root).count(), 0);
    assert!(!ui.inspector.is_open());
    assert!(Arc::ptr_eq(ui.tree.observer().unwrap(), &observer));
}

#[test]
fn devtools_detaches_when_the_surface_tree_or_store_is_replaced() {
    use fret_core::{
        KeyCode, KeyStroke,
        observe::{CoreFrameStats, UiObserver},
    };
    use std::sync::Arc;

    struct Observer;
    impl UiObserver for Observer {
        fn on_frame(&self, _: CoreFrameStats) {}
    }

    let f12 = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Function(12), Default::default()),
        repeat: false,
    };
    for replace_tree in [false, true] {
        for redraw_first in [false, true] {
            let (mut ui, mut app, input) = external_widget();
            let mut text = TextLayoutCache::new();
            let observer: Arc<dyn UiObserver> = Arc::new(Observer);
            ui.tree.set_observer(Some(observer.clone()));
            assert!(
                ui.inspector_input(SURFACE, &mut app, true, Default::default(), &f12)
                    .unwrap()
            );
            let pick = ui.tree.find_by_key(ui.root, "pick").unwrap();
            let node_count = ui.tree.len();
            if replace_tree {
                ui.tree = UiTree::new();
                ui.root = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
                ui.tree.set_observer(Some(observer.clone()));
            } else {
                ui.store = fret_data::DataStore::new();
            }
            if redraw_first {
                ui.step_with_app(SURFACE, input, &mut text, &mut app)
                    .unwrap();
            } else {
                assert!(
                    ui.inspector_input(SURFACE, &mut app, true, Default::default(), &f12)
                        .unwrap()
                );
            }
            assert!(!ui.inspector.is_open());
            assert!(Arc::ptr_eq(ui.tree.observer().unwrap(), &observer));
            assert_eq!(ui.tree.surface_layers(ui.root).count(), 0);
            if !replace_tree {
                assert!(ui.tree.kind(pick).is_none());
                assert!(ui.tree.len() < node_count);
            }
            assert!(
                ui.inspector_input(SURFACE, &mut app, true, Default::default(), &f12)
                    .unwrap()
            );
            assert!(ui.inspector.is_open());
            ui.step_with_app(SURFACE, input, &mut text, &mut app)
                .unwrap();
        }
    }
}

#[test]
fn devtools_pick_is_clickable_above_a_modal() {
    use crate::session::input::surface_input;
    use fret_core::{
        KeyCode, KeyStroke, PointerButton,
        behaviors::{Layer, LayerKind},
        input::PointerPhase,
    };

    let (mut ui, mut app, input) = external_widget();
    let mut text = TextLayoutCache::new();
    text.register_font_bytes(ttf_noto_sans::REGULAR);
    let modal = ui
        .tree
        .spawn_child(ui.root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    ui.tree
        .open_presentation(fret_core::behaviors::OpenPresentation::surface(
            ui.root,
            Layer::new(modal, LayerKind::Modal),
        ))
        .unwrap();
    let f12 = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Function(12), Default::default()),
        repeat: false,
    };
    assert!(
        ui.inspector_input(SURFACE, &mut app, true, Default::default(), &f12)
            .unwrap()
    );
    let input = SurfaceFrameInput::new(
        ui.root,
        ViewportMetrics::new([640.0, 480.0]),
        1.0,
        input.delta_seconds,
    );
    ui.step_with_app(SURFACE, input, &mut text, &mut app)
        .unwrap();
    let top = ui.tree.surface_layers(ui.root).next_back().unwrap();
    assert_eq!(top.kind, LayerKind::Persistent);
    let pick = ui.tree.find_by_key(ui.root, "pick").unwrap();
    let bounds = ui.tree.bounds(pick).unwrap();
    let point = [
        bounds.x + bounds.width / 2.0,
        bounds.y + bounds.height / 2.0,
    ];
    let mut clipboard = ClipboardService::default();
    for phase in [
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        let event = phase.at(PointerId::Mouse, point);
        let mut response = surface_input(&mut ui, &event, |_| None);
        drain_actions(
            &mut app,
            &mut clipboard,
            (crate::HostWindowId::PRIMARY, SURFACE),
            &mut ui,
            Some(&event),
            &mut response,
            &mut text,
        );
    }
    let select = PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, [1.0, 1.0]);
    assert!(
        ui.inspector_input(SURFACE, &mut app, true, Default::default(), &select)
            .unwrap()
    );
    assert_eq!(ui.tree.layer_surface(top.root), Some(ui.root));
    assert!(
        ui.inspector_input(SURFACE, &mut app, true, Default::default(), &f12)
            .unwrap()
    );
    assert_eq!(
        ui.tree
            .surface_layers(ui.root)
            .map(|layer| layer.root)
            .collect::<Vec<_>>(),
        [modal]
    );
}
