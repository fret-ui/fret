use fret_core::layout::{Length, ViewportMetrics};
use fret_core::text::TextLayoutCache;
use fret_core::{InputEvent, InputResponse, NodeId, NodeKind, NodeStyle, PointerId, UiTree};

use super::helpers::SURFACE;
use crate::SurfaceId;
use crate::session::{ClipboardService, HostApp, HostedSurface, driver::drain_actions};

#[test]
fn modal_opened_during_publication_fences_queued_engine_motion() {
    use fret_core::behaviors::{Layer, LayerKind, OpenPresentation};

    struct App {
        root: NodeId,
        modal_to_open: Option<NodeId>,
        motion_delivered: Vec<bool>,
    }
    impl HostApp for App {
        fn flush_surface_mounts(
            &mut self,
            _: SurfaceId,
            runtime: &mut crate::UiSurfaceRuntime<'_>,
        ) -> Result<(), fret_data::BlueprintError> {
            if let Some(modal) = self.modal_to_open.take() {
                runtime
                    .frame
                    .tree_mut()
                    .open_presentation(OpenPresentation::surface(
                        self.root,
                        Layer::new(modal, LayerKind::Modal),
                    ))
                    .unwrap();
            }
            Ok(())
        }

        fn on_actions(
            &mut self,
            _: SurfaceId,
            _: &mut HostedSurface,
            event: Option<&InputEvent>,
            _: &mut InputResponse,
            _: &mut ClipboardService,
            _: &mut TextLayoutCache,
        ) -> Vec<crate::HostCommand> {
            self.motion_delivered
                .push(matches!(event, Some(InputEvent::PointerMove { .. })));
            Vec::new()
        }
    }

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let modal = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut app = App {
        root,
        modal_to_open: None,
        motion_delivered: Vec::new(),
    };
    let event = InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: [0.0; 2],
        delta: [12.0, -4.0],
    };
    let mut clipboard = ClipboardService::default();
    let mut text = TextLayoutCache::new();
    for modal_to_open in [None, Some(modal)] {
        app.modal_to_open = modal_to_open;
        drain_actions(
            &mut app,
            &mut clipboard,
            (crate::HostWindowId::PRIMARY, SURFACE),
            &mut ui,
            crate::session::driver::ActionEvent::EngineMotion(&event),
            &mut InputResponse::default(),
            &mut text,
        );
        assert_eq!(
            ui.tree.active_modal_for(root, root).map(|layer| layer.root),
            modal_to_open
        );
    }
    drain_actions(
        &mut app,
        &mut clipboard,
        (crate::HostWindowId::PRIMARY, SURFACE),
        &mut ui,
        Some(&event),
        &mut InputResponse::default(),
        &mut text,
    );
    assert_eq!(app.motion_delivered, [true, false, true]);
}

#[test]
fn native_host_decides_before_publishing_modal_dismissal() {
    use fret_core::behaviors::{DismissAttempt, DismissReason, Layer, LayerKind, PlacementTarget};
    use fret_core::layout::{LayoutPass, RootSizing};
    use fret_core::{ActionId, EventKind, PointerButton, UiAction};

    struct App {
        allow: bool,
        observations: Vec<(DismissAttempt, Option<NodeId>, String)>,
        actions: Vec<UiAction>,
    }

    impl HostApp for App {
        fn accept_dismiss_attempt(
            &mut self,
            surface: SurfaceId,
            ui: &HostedSurface,
            attempt: DismissAttempt,
        ) -> bool {
            assert_eq!(surface, SURFACE);
            assert!(ui.tree.layers().contains(attempt.root));
            assert!(ui.tree.pending_actions().is_empty());
            let focus = ui.tree.focused();
            let draft = ui.tree.text_edit(focus.unwrap()).unwrap().draft();
            self.observations.push((attempt, focus, draft.to_owned()));
            self.allow
        }

        fn unhandled_action(&mut self, surface: SurfaceId, action: UiAction) {
            assert_eq!(surface, SURFACE);
            self.actions.push(action);
        }
    }

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let previous = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.focus_mode = fret_core::FocusMode::All;
                style.width = Length::Px(20.0);
                style.height = Length::Px(20.0);
            }),
        )
        .unwrap();
    let modal = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(80.0);
            style.height = Length::Px(50.0);
        }),
    );
    let field = tree
        .spawn_child(
            modal,
            NodeKind::Text("Saved".into()),
            NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::All),
        )
        .unwrap();
    tree.set_text_input(field, Some(Default::default()));
    tree.set_event_actions(modal, &[(EventKind::Dismiss, ActionId(1))]);
    assert!(tree.set_focus_in(root, previous));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(modal, LayerKind::Modal).with(|layer| {
            layer.initial_focus = Some(field);
            layer.placement_target = Some(PlacementTarget::ViewportCenter);
            layer.dismiss_on_backdrop = true;
        }),
    ))
    .unwrap();
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([200.0, 120.0])).for_root(root, RootSizing::Surface),
    );
    assert!(
        tree.dispatch(
            root,
            InputEvent::TextCommit(" edit".into()),
            Default::default()
        )
        .consumed
    );
    let draft = tree.text_edit(field).unwrap().draft().to_owned();
    assert_ne!(draft, "Saved");
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut text = TextLayoutCache::new();
    let mut app = App {
        allow: false,
        observations: Vec::new(),
        actions: Vec::new(),
    };
    let mut clipboard = ClipboardService::default();
    let point = [5.0, 5.0];

    for (index, allow) in [false, true].into_iter().enumerate() {
        app.allow = allow;
        let down = InputEvent::PointerDown {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            point,
        };
        let mut response = ui.tree.dispatch(root, down.clone(), Default::default());
        assert!(response.consumed);
        assert!(
            drain_actions(
                &mut app,
                &mut clipboard,
                (crate::HostWindowId::PRIMARY, SURFACE),
                &mut ui,
                Some(&down),
                &mut response,
                &mut text,
            )
            .is_empty()
        );
        assert_eq!(app.observations.len(), index);
        let up = InputEvent::PointerUp {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            point,
        };
        let mut response = ui.tree.dispatch(root, up.clone(), Default::default());
        assert!(response.consumed);
        assert!(
            drain_actions(
                &mut app,
                &mut clipboard,
                (crate::HostWindowId::PRIMARY, SURFACE),
                &mut ui,
                Some(&up),
                &mut response,
                &mut text,
            )
            .is_empty()
        );
        let (attempt, focus, observed_draft) = app.observations.last().unwrap();
        assert_eq!(
            (attempt.root, attempt.surface, attempt.reason),
            (modal, root, DismissReason::Backdrop)
        );
        assert_eq!(*focus, Some(field));
        assert_eq!(observed_draft, &draft);
        if !allow {
            assert_eq!(ui.tree.focused(), Some(field));
            assert_eq!(ui.tree.text_edit(field).unwrap().draft(), draft);
            assert!(app.actions.is_empty());
        }
    }
    assert_eq!(app.observations.len(), 2);
    assert!(!ui.tree.layers().contains(modal));
    assert_eq!(ui.tree.focused(), Some(previous));
    assert!(app.actions.is_empty());
    let _ = drain_actions(
        &mut app,
        &mut clipboard,
        (crate::HostWindowId::PRIMARY, SURFACE),
        &mut ui,
        None,
        &mut InputResponse::default(),
        &mut text,
    );
    assert!(
        matches!(app.actions.as_slice(), [UiAction::Trigger { source, action: ActionId(1), .. }] if *source == modal)
    );
}
