use super::*;

#[test]
fn composition_blocks_tab_cycle_interception_and_escape_drag_cancel() {
    use crate::session::{
        HostSession, HostedSurface, NativeKey, SurfaceCoordinates,
        driver::native_shutdown::NoWindows, input::prepare_native_input,
    };
    use dockspace::{DockLayout, DockNode, LogicalPoint};
    use fret_core::{
        FocusMode, KeyCode, KeyStroke, NodeKind, NodeStyle, SeatId, UiTree,
        text::{TextInputTarget, TextTargetStamp},
    };
    use winit::{
        event::ElementState,
        keyboard::{Key, NamedKey},
    };

    for builtin in [true, false] {
        let surface = || {
            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::Box, Default::default());
            HostedSurface::new(tree, Default::default(), Default::default(), root)
        };
        let primary = HostWindowId::PRIMARY;
        let root = SurfaceId::ROOT;
        let sibling = SurfaceId(root.0 + 1);
        let mut session = HostSession::new_with_fonts(
            crate::HostConfig {
                backend: crate::HostBackend::Cpu,
                ..Default::default()
            },
            surface(),
            crate::FontPolicy::BundledOnly,
        );
        assert!(session.add_tab(
            sibling,
            surface(),
            fret_core::behaviors::KeepLifecycle::Keep
        ));
        let tabs = [root, sibling].map(|id| ItemId::try_new(id.0).unwrap());
        session
            .set_dockspace(DockLayout::single(DockNode::tabs(tabs)))
            .unwrap();
        let mapping = SurfaceCoordinates::new([800, 600], 1., 1.).mapping();
        let dock = session.dock.as_mut().unwrap();
        let frame = dock
            .prepare(&(), &mut session.text, mapping.logical_size(), 1.)
            .unwrap();
        dock.present_for_test(frame, mapping).unwrap();
        let ui = session.surface_mut(root).unwrap();
        let node = ui
            .tree
            .spawn_child(
                ui.root,
                if builtin {
                    NodeKind::Text("".into())
                } else {
                    NodeKind::Box
                },
                NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
            )
            .unwrap();
        let mut text = fret_core::text::TextLayoutCache::new();
        let mut view = fret_editor::EditorView::default();
        let mut bridge = crate::TextSurfaceHostBridge::new(node);
        let mark = InputEvent::ImePreedit {
            text: "拼".into(),
            selection_utf16: None,
        };
        if builtin {
            ui.tree.set_text_input(node, Some(Default::default()));
            ui.tree.set_focus(Some(node));
            assert!(ui.tree.dispatch(ui.root, mark, Default::default()).consumed);
        } else {
            bridge.mount(&mut ui.tree);
            ui.tree.set_focus(Some(node));
            view.attach_input(TextTargetStamp::new(
                1,
                1,
                ui.tree.seat_stamp(SeatId::PRIMARY),
            ));
            bridge.sync_focus(&mut ui.tree, ui.root, &mut view);
            let bounds = fret_render::Rect::new(0., 0., 240., 80.);
            view.prepare_frame(bounds, &mut text);
            bridge.sync_ime(ui, &mut view, (0., 0.));
            let request =
                crate::text_surface::ime_request(ui.custom_ime().unwrap(), &mark).unwrap();
            view.apply_input(request).unwrap();
            view.prepare_frame(bounds, &mut text);
            bridge.sync_ime(ui, &mut view, (0., 0.));
            assert!(ui.tree.active_ime_editors().next().is_none());
        }
        assert!(ui.has_active_ime());
        let cycle = InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::Tab,
                Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            ),
            repeat: false,
        };
        assert_eq!(
            prepare_native_input(
                ui,
                (root, None),
                &cycle.clone().into(),
                &mut text,
                &mut (),
                |_| true,
                |_, _| panic!("composition intercepted")
            )
            .unwrap(),
            Some(false)
        );
        let mut driver = Driver::new(session, ());
        assert!(!driver.handle_dock_tab_cycle_key(&NoWindows, &cycle));
        let dock = driver.session.dock.as_mut().unwrap();
        let frame = &dock.presented.as_ref().unwrap().surface;
        let tab = frame.tabs()[0].bounds();
        let point =
            LogicalPoint::new(f64::from(tab.x + 8.), f64::from(tab.y + tab.height / 2.)).unwrap();
        let press = dock_sample(
            None,
            (InputDeviceId::DEFAULT, PointerId::Mouse),
            PointerButton::Primary,
            Default::default(),
        );
        dock.input
            .pointer_down(
                &mut dock.dock,
                &mut dock.chrome,
                frame,
                point,
                press,
                PointerClearance::Unobstructed,
                frame.pane_metrics(),
            )
            .unwrap();
        dock.input
            .pointer_move(
                &mut dock.dock,
                &mut dock.chrome,
                frame,
                LogicalPoint::new(100., 100.).unwrap(),
                DragModifiers::default(),
                press,
                frame.pane_metrics(),
            )
            .unwrap();
        assert!(dock.has_active_manipulation());
        driver.route_key(
            &NoWindows,
            primary,
            NativeKey {
                key: &Key::Named(NamedKey::Escape),
                key_without_modifiers: None,
                physical_key: None,
                state: ElementState::Pressed,
                repeat: false,
                text: None,
                modifiers: Default::default(),
                right_alt: false,
                is_synthetic: false,
            },
        );
        let dock = driver.session.dock.as_mut().unwrap();
        assert!(dock.has_active_manipulation());
        assert!(dock.input.cancel(&mut dock.dock, &mut dock.chrome));
        driver
            .session
            .surface_mut(root)
            .unwrap()
            .tree
            .set_focus(None);
        assert!(driver.handle_dock_tab_cycle_key(&NoWindows, &cycle));
    }
}
