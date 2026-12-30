//! Host-owned sibling text surfaces on one retained tree.
#![forbid(unsafe_code)]
#![cfg(not(target_arch = "wasm32"))]
use fret_a11y::{Accessibility, GraftTarget};
use fret_core::{
    FocusMode, InputEvent, KeyCode, KeyStroke, NodeKind, NodeStyle, PointerId, SeatId, UiTree,
    WakeDemand,
    layout::{Display, Overflow},
    layout::{LayoutPass, Length, Position, ViewportMetrics},
    text::{TextInputRequest, TextInputTarget, TextTargetStamp},
};
use fret_editor::*;
use fret_host::{
    PaintOverlayMux, SurfaceId, TextSurfaceHostBridge,
    session::{HostApp, HostedSurface},
    text_surface::TextGesture,
};
use fret_render::{Color, DrawList, Rect};
#[path = "inline_peek/render.rs"]
mod render;
const SIZE: [u32; 2] = [800, 520];
const PARENT: &str = r#"use crate::workspace::{Index, Location, Symbol};

impl Workspace {
    pub fn definition(&self, name: &str) -> Option<Location> {
        let symbol = self.index.resolve(name)?;
        let file = self.files.get(symbol.file)?;
        Some(file.location(symbol.range))
    }

    pub fn references(&self, symbol: &Symbol) -> Vec<Location> {
        self.index.references(symbol).collect()
    }
}
"#;
const CHILD: &str = r#"impl Index {
    pub fn resolve(&self, name: &str) -> Option<&Symbol> {
        let key = self.names.get(name)?;
        self.symbols.get(key)
    }

    // Find all usages in the active workspace.
    pub fn references(&self, symbol: &Symbol) -> References {
        self.usages.lookup(symbol.id)
    }
}
"#;
struct Pane {
    bridge: TextSurfaceHostBridge,
    view: EditorView,
}
impl Pane {
    fn sync(&mut self, ui: &mut HostedSurface, cache: &mut TextLayoutCache) {
        let node = self.bridge.node();
        self.bridge
            .sync_focus(&mut ui.tree, ui.root, &mut self.view);
        let focus = ui.tree.focused() == Some(node);
        if focus != self.view.is_focused() {
            self.view.set_focused(focus, 0);
        }
        self.view
            .prepare_frame(ui.tree.bounds(node).unwrap(), cache);
        let scroll = self.view.scroll_offset();
        self.bridge.sync_ime(ui, &mut self.view, scroll);
    }
    fn dispatch<'a>(
        &mut self,
        ui: &mut HostedSurface,
        event: &'a InputEvent,
    ) -> (fret_core::InputResponse, Option<TextGesture<'a>>) {
        self.bridge.observe_pre_dispatch(&ui.tree, event);
        let mut response = ui.tree.dispatch(ui.root, event.clone(), Default::default());
        let gesture = self.bridge.route(ui, event, &mut response, &mut self.view);
        (response, gesture)
    }
}
struct DualApp<'a> {
    parent: Option<&'a mut Pane>,
    child: Option<&'a mut Pane>,
}
impl HostApp for DualApp<'_> {
    fn paint_overlays<'a>(&'a mut self, _: SurfaceId, mux: &mut PaintOverlayMux<'a>) {
        assert!(mux.is_empty());
        for pane in [self.parent.as_deref_mut(), self.child.as_deref_mut()]
            .into_iter()
            .flatten()
        {
            assert!(mux.push(pane.bridge.node(), &mut pane.view));
        }
    }
    fn paint_overlay(&mut self, _: SurfaceId) -> Option<&mut dyn fret_core::paint::PaintOverlay> {
        panic!("registered surfaces must bypass the legacy overlay")
    }
    fn publish_custom_text_a11y(
        &mut self,
        _: SurfaceId,
        ui: &HostedSurface,
        _: &mut TextLayoutCache,
        access: &mut Accessibility,
    ) {
        for p in [self.parent.as_deref_mut(), self.child.as_deref_mut()]
            .into_iter()
            .flatten()
        {
            p.bridge
                .publish(&ui.tree, access, &p.view, p.view.scroll_offset())
                .unwrap();
        }
    }
}
struct Scene {
    ui: HostedSurface,
    access: Accessibility,
    store: SharedEditorStore,
    cache: TextLayoutCache,
    parent: Pane,
    child: Pane,
    session: InlinePeekSession,
    visible: bool,
}
impl Scene {
    fn new(same: bool, light: bool, mode: SettlementMode) -> Self {
        let mut cache = TextLayoutCache::new();
        for font in [
            include_bytes!("../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf")
                .as_slice(),
            include_bytes!("../../../registries/fret-ui-app/fonts/InterVariable.ttf").as_slice(),
        ] {
            assert_eq!(cache.register_font_bytes(font), 1);
        }
        let mut tree = UiTree::new();
        let style = NodeStyle::default().with(|s| {
            s.width = Length::Px(SIZE[0] as f32);
            s.height = Length::Px(SIZE[1] as f32);
        });
        let root = tree.spawn(NodeKind::Box, style.clone());
        let store = SharedEditorStore::default();
        let a = store
            .borrow_mut()
            .open_document(&format!("{PARENT}{}", "\n".repeat(40)), mode);
        let b = if same {
            a
        } else {
            store.borrow_mut().open_document(CHILD, mode)
        };
        let mut pane = |key, id| {
            let node = tree
                .spawn_child(
                    root,
                    NodeKind::Box,
                    style.clone().with(|s| {
                        s.focus_mode = FocusMode::All;
                        s.position = Position::Absolute;
                    }),
                )
                .unwrap();
            let mut bridge = TextSurfaceHostBridge::new(node);
            bridge.mount(&mut tree);
            let v = store.borrow_mut().open_view(key).unwrap();
            let mut view = EditorView::from_store(store.clone(), v).unwrap();
            view.mount_overlay(node);
            view.attach_input(TextTargetStamp::new(
                id,
                1,
                tree.seat_stamp(SeatId::PRIMARY),
            ));
            view.set_config(EditorViewConfig::default().with(|c| {
                c.show_minimap = false;
                c.font_family = "JetBrains Mono".into();
                c.font_size = 15.;
            }));
            view.set_grammar(Box::new(RustGrammar));
            let mut theme = if light {
                EditorTheme::light()
            } else {
                EditorTheme::dark()
            };
            theme.background = match (light, id) {
                (true, 1) => Color::WHITE,
                (true, _) => Color::from_srgb8(249, 250, 252, 255),
                (false, 1) => Color::from_srgb8(30, 31, 34, 255),
                _ => Color::from_srgb8(35, 37, 40, 255),
            };
            view.set_theme(theme);
            Pane { bridge, view }
        };
        let mut parent = pane(a, 1);
        let child = pane(b, 2);
        tree.set_focus(Some(parent.bridge.node()));
        let mut header = InlinePeekHeader::default();
        header.title = "index.rs".into();
        header.location_label = "src/workspace   /   Index::resolve".into();
        header.current_index = 1;
        header.total_count = 3;
        let session =
            InlinePeekSession::open(&mut parent.view, 4, header, Default::default()).unwrap();
        let mut access = Accessibility::default();
        access.set_active(true);
        let mut scene = Self {
            ui: HostedSurface::new(tree, Default::default(), Default::default(), root),
            access,
            store,
            cache,
            parent,
            child,
            session,
            visible: true,
        };
        scene.sync();
        scene
    }
    fn rect(&self) -> Rect {
        self.session
            .peek_content_rect(self.parent.view.snapshot())
            .unwrap()
    }
    fn sync(&mut self) {
        let pass = || LayoutPass::new(ViewportMetrics::new(SIZE.map(|x| x as f32)));
        self.ui.tree.layout(pass());
        let parent = self.parent.bridge.node();
        let node = self.child.bridge.node();
        let eligible = self.ui.tree.occupant_id(parent).is_some()
            && self.ui.tree.eligibility(parent).is_focus_eligible();
        if eligible {
            self.parent.sync(&mut self.ui, &mut self.cache);
        }
        if !eligible || !self.session.is_open(&self.parent.view) {
            self.session.close(&mut self.parent.view);
            if self.ui.tree.occupant_id(node).is_some() {
                let old =
                    std::mem::replace(&mut self.child.bridge, TextSurfaceHostBridge::new(node));
                let owned_ime = self.ui.custom_ime().is_some_and(|s| s.node() == node);
                old.teardown(&mut self.ui, &mut self.access, &mut self.child.view);
                if owned_ime {
                    assert!(self.ui.custom_ime().is_none());
                }
                assert!(
                    self.store
                        .borrow_mut()
                        .close_view(self.child.view.view_key())
                );
                assert!(self.ui.tree.remove_subtree(node));
                self.visible = false;
                self.restore_focus();
            }
        } else if let Some(r) = self.session.peek_content_rect(self.parent.view.snapshot()) {
            if !self.visible {
                self.child.bridge.mount(&mut self.ui.tree);
            }
            self.visible = true;
            self.ui
                .tree
                .node_mut(node)
                .unwrap()
                .edit_style(|s| {
                    s.display = Display::Flex;
                    s.inset.left = Some(Length::Px(r.x));
                    s.inset.top = Length::Px(r.y);
                    s.width = Length::Px(r.width);
                    s.height = Length::Px(r.height);
                })
                .unwrap();
            self.ui.tree.layout(pass());
            self.child.bridge.invalidate_geometry();
            self.child.sync(&mut self.ui, &mut self.cache);
        } else if self.visible {
            let focused = self.ui.tree.focused() == Some(node);
            self.visible = false;
            self.child
                .bridge
                .suspend(&mut self.ui, &mut self.child.view);
            self.child.view.pointer_up();
            self.child.view.set_focused(false, 0);
            self.ui
                .tree
                .node_mut(node)
                .unwrap()
                .edit_style(|s| s.display = Display::None)
                .unwrap();
            self.ui.tree.layout(pass());
            if focused {
                self.restore_focus();
            }
        }
        let ui = &mut self.ui;
        let tree_id = ui.accessibility_tree_id();
        let graft = GraftTarget { tree_id, scale: 1. };
        self.access
            .begin_custom_text_publish(&ui.tree, ui.root, tree_id);
        let mut app = DualApp {
            parent: eligible.then_some(&mut self.parent),
            child: self.visible.then_some(&mut self.child),
        };
        app.publish_custom_text_a11y(SurfaceId::ROOT, ui, &mut self.cache, &mut self.access);
        self.access.finish_custom_text_publish();
        let _ = self
            .access
            .update(&ui.tree, ui.root, &mut self.cache, graft);
        for p in [app.parent, app.child].into_iter().flatten() {
            assert!(
                self.access
                    .retain_custom_text(&ui.tree, p.bridge.node(), &p.view)
            );
        }
        if eligible {
            assert_eq!(ui.custom_ime().unwrap().node(), ui.tree.focused().unwrap());
        }
    }
    fn restore_focus(&mut self) {
        let parent = self.parent.bridge.node();
        let tree = &mut self.ui.tree;
        let order = tree.sequential_focus_order(self.ui.root, SeatId::PRIMARY);
        let target = if order.contains(&parent) {
            Some(parent)
        } else {
            order.first().copied()
        };
        tree.set_focus(target);
        if target == Some(parent) {
            self.parent.sync(&mut self.ui, &mut self.cache);
        }
    }
    fn draw(&mut self) -> DrawList {
        let mut input = fret_data::frame::SurfaceFrameInput::new(
            self.ui.root,
            ViewportMetrics::new(SIZE.map(|n| n as f32)),
            1.,
            0.,
        );
        input.force_extract = true;
        let mut app = DualApp {
            parent: Some(&mut self.parent),
            child: self.visible.then_some(&mut self.child),
        };
        let result = self
            .ui
            .step_with_app(SurfaceId::ROOT, input, &mut self.cache, &mut app)
            .unwrap();
        assert!(result.repainted);
        self.ui.draw_list().clone()
    }
    fn wheel(&mut self, event: &InputEvent, point: [f32; 2]) -> ([f32; 2], [f32; 2], [f32; 2]) {
        let (mut response, gesture) = self.child.dispatch(&mut self.ui, event);
        let Some(TextGesture::Scroll(delta)) = gesture else {
            panic!("{event:?}: {gesture:?}")
        };
        let rest = self.child.view.scroll_at(point, delta);
        let remaining = self.parent.view.scroll_at(point, rest);
        let result = self.child.bridge.finish_wheel_remainder(
            &mut self.ui,
            event,
            &mut response,
            delta,
            remaining,
        );
        assert_eq!(remaining, result.remaining());
        (delta, rest, remaining)
    }
    fn focus_child(&mut self) {
        self.ui.tree.set_focus(Some(self.child.bridge.node()));
        self.sync();
        self.parent.sync(&mut self.ui, &mut self.cache);
        assert_eq!(
            self.ui.custom_ime().unwrap().node(),
            self.child.bridge.node()
        );
    }
    fn close(mut self) {
        let node = self.child.bridge.node();
        let key = self.child.view.view_key();
        let stamp = self.child.view.input_status().stamp();
        self.child
            .bridge
            .sync_wake(&self.ui.tree, self.ui.root, WakeDemand::ContinuousFrame);
        assert!(self.session.close(&mut self.parent.view));
        self.sync();
        assert!(self.ui.tree.pointer_capture(PointerId::Mouse).is_none());
        assert_ne!(stamp.target, self.child.view.input_status().stamp().target);
        assert!(!self.child.view.has_pending_host_proposals());
        assert!(
            !self
                .access
                .retain_custom_text(&self.ui.tree, node, &self.child.view)
        );
        assert!(self.ui.custom_ime().is_none_or(|s| s.node() != node));
        assert_eq!(
            self.ui.tree.surface_wake_demand(self.ui.root, 0).demand,
            WakeDemand::Parked
        );
        assert!(self.store.borrow().view(key).is_none());
        assert!(self.ui.tree.occupant_id(node).is_none());
        assert!(self.parent.view.snapshot().bands().is_empty());
        assert_eq!(
            self.ui.custom_ime().unwrap().node(),
            self.parent.bridge.node()
        );
    }
}
#[test]
fn sibling_ime_focus_geometry_escape_and_shared_history() {
    for same in [false, true] {
        let mut s = Scene::new(same, false, SettlementMode::Standalone);
        let _ = s.draw();
        s.focus_child();
        let node = s.child.bridge.node();
        assert!(s.child.view.paste("test", 1).unwrap());
        s.sync();
        assert_eq!(s.parent.view.rope().byte_at(0) == Some(b't'), same);
        if same {
            assert!(s.parent.view.undo().unwrap());
        } else {
            assert!(s.child.view.undo().unwrap());
        }
        s.sync();
        assert_eq!(
            s.child.view.rope().byte_at(0),
            Some(if same { b'u' } else { b'i' })
        );
        let stamp = s.ui.custom_ime().unwrap().input_stamp();
        s.child
            .bridge
            .apply_input(
                &mut s.child.view,
                TextInputRequest::SetMarkedText {
                    expected_target: stamp.target,
                    expected_content: stamp.content,
                    expected_composition: stamp.composition,
                    replace_range_utf16: None,
                    text: "输入".into(),
                    relative_selection_utf16: [2, 2],
                    clauses: vec![],
                },
            )
            .unwrap();
        s.sync();
        let before = s.ui.custom_ime().unwrap();
        assert!(before.is_composing());
        let stamp = before.input_stamp();
        let epoch = before.ime_epoch();
        let y = before.cursor_area().y;
        let rect = s.rect();
        let action = s.parent.view.snapshot().overlay_hits()[0].action();
        s.parent.view.set_scroll(0., 19.);
        s.sync();
        assert_eq!(s.rect().y, rect.y - 19.);
        assert_eq!(s.ui.tree.bounds(node).unwrap().y, rect.y - 19.);
        assert!(s.session.handle().decode_hit_action(action).is_none());
        let after = s.ui.custom_ime().unwrap();
        assert!(after.is_composing());
        assert_eq!(after.ime_epoch(), epoch);
        assert_eq!(after.cursor_area().y, y - 19.);
        let current = after.input_stamp();
        assert_eq!(stamp.target, current.target);
        assert_eq!(stamp.composition, current.composition);
        assert_ne!(stamp.geometry, current.geometry);
        let escape = InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Escape, Default::default()),
            repeat: false,
        };
        assert!(matches!(
            s.child.dispatch(&mut s.ui, &escape).1,
            Some(TextGesture::InputApplied)
        ));
        s.sync();
        assert!(s.child.view.active_preedit().is_none());
        assert_eq!(s.ui.tree.focused(), Some(node));
        let stroke = KeyStroke::logical(KeyCode::Escape, Default::default());
        let repeated = InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: true,
        };
        let (response, gesture) = s.child.dispatch(&mut s.ui, &repeated);
        assert!(response.consumed && gesture.is_none());
        assert!(s.child.dispatch(&mut s.ui, &escape).1.is_none());
        assert!(
            s.child
                .dispatch(&mut s.ui, &InputEvent::KeyUp { stroke })
                .1
                .is_none()
        );
        assert!(matches!(
            s.child.dispatch(&mut s.ui, &escape).1,
            Some(TextGesture::Escape)
        ));
        s.close();
    }
}
#[test]
fn residual_wheel_and_unsettled_teardown() {
    let mut s = Scene::new(false, false, SettlementMode::HostSettled);
    s.focus_child();
    let r = s.rect();
    let point = [r.x + 80., r.y + 50.];
    let event = InputEvent::Wheel {
        id: PointerId::Mouse,
        point,
        delta: [11., 160.],
        modifiers: Default::default(),
    };
    let before = s.child.view.scroll_offset();
    let (delta, rest, remaining) = s.wheel(&event, point);
    let after = s.child.view.scroll_offset();
    assert_eq!(remaining, [11., 0.]);
    assert!(rest[1] > 0. && rest[1] < delta[1]);
    assert_eq!(rest[0], delta[0]);
    assert_eq!(rest[1], delta[1] - (after.1 - before.1) as f32);
    assert_eq!(s.parent.view.scroll_offset().1, rest[1] as f64);
    s.sync();
    let r = s.rect();
    let press = InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: [r.x + 80., r.y + 20.],
        button: fret_core::PointerButton::Primary,
    };
    assert!(matches!(
        s.child.dispatch(&mut s.ui, &press).1,
        Some(TextGesture::Press { .. })
    ));
    assert!(s.ui.tree.pointer_capture(PointerId::Mouse).is_some());
    assert!(matches!(
        s.child.view.paste_with_outcome("change", 2),
        Ok(TransactionOutcome::Proposed(_))
    ));
    assert!(s.child.view.has_pending_host_proposals());
    let store = s.store.clone();
    let key = s.child.view.document_key();
    s.close();
    assert_eq!(store.borrow().document(key).unwrap().proposals().len(), 0);
}

#[test]
fn pending_paste_cannot_claim_a_pointer_press_while_store_is_borrowed() {
    let mut s = Scene::new(false, false, SettlementMode::HostSettled);
    let r = s.rect();
    let press = InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: [r.x + 80., r.y + 20.],
        button: fret_core::PointerButton::Primary,
    };
    assert!(matches!(
        s.child.view.paste_with_outcome("change", 2),
        Ok(TransactionOutcome::Proposed(_))
    ));
    let _exclusive = s.store.borrow_mut();
    let (response, gesture) = s.child.dispatch(&mut s.ui, &press);
    assert_eq!(response.target, Some(s.child.bridge.node()));
    assert!(gesture.is_none());
    // Core owns an implicit press. The editor must not claim a drag lease.
    assert!(s.child.bridge.drag_elapsed_ms(1).is_none());
}

#[test]
fn peek_publications_follow_clipping_folds_and_owner_retirement() {
    let mut s = Scene::new(false, false, SettlementMode::Standalone);
    let handle = s.session.handle();
    let original = s.rect();
    let v = &mut s.parent.view;
    let bounds = s.ui.tree.bounds(s.parent.bridge.node()).unwrap();
    let code = v.snapshot().regions().code_rect;
    let hits = v.snapshot().overlay_hits().to_vec();
    assert_eq!(hits.len(), 3);
    for (hit, action) in hits.iter().zip([
        InlinePeekAction::Previous,
        InlinePeekAction::Next,
        InlinePeekAction::Close,
    ]) {
        assert_eq!(handle.decode_hit_action(hit.action()), Some(action));
    }
    v.set_scroll(0., f64::from(original.y - code.y + 12.));
    v.prepare_frame(bounds, &mut s.cache);
    let partial = handle.peek_content_rect(v.snapshot()).unwrap();
    assert_eq!(partial.y, code.y);
    assert_eq!(partial.height, original.height - 12.);
    assert!(v.snapshot().overlay_hits().is_empty());
    v.set_scroll(0., 500.);
    v.prepare_frame(bounds, &mut s.cache);
    assert!(handle.peek_content_rect(v.snapshot()).is_none());
    v.set_scroll(0., 0.);
    let fold = FoldRange::new(2, 7);
    v.toggle_fold_range(fold);
    v.prepare_frame(bounds, &mut s.cache);
    assert!(handle.peek_content_rect(v.snapshot()).is_none());
    v.toggle_fold_range(fold);
    v.prepare_frame(bounds, &mut s.cache);
    assert_eq!(handle.peek_content_rect(v.snapshot()), Some(original));
    let close = v.snapshot().overlay_hits()[2];
    let r = close.bounds();
    assert_eq!(
        v.pointer_down([r.x + 3., r.y + 3.], 1, Default::default(), 0, &mut s.cache)
            .overlay_action,
        Some(close.action())
    );
    assert!(v.captured_overlay().is_some());
    assert!(s.session.close(v));
    assert!(!s.session.close(v));
    assert!(v.captured_overlay().is_none() && v.snapshot().bands().is_empty());
    assert!(handle.decode_hit_action(close.action()).is_none());
    let second = InlinePeekSession::open(v, 4, Default::default(), Default::default()).unwrap();
    v.prepare_frame(bounds, &mut s.cache);
    let action = v.snapshot().overlay_hits()[0].action();
    assert!(second.handle().decode_hit_action(action).is_some());
    s.parent.bridge.teardown(&mut s.ui, &mut s.access, v);
    assert!(second.handle().decode_hit_action(action).is_none());
    assert!(!second.close(v));
}

#[test]
fn retiring_same_document_child_preserves_parent_proposal() {
    let mut s = Scene::new(true, false, SettlementMode::HostSettled);
    assert!(matches!(
        s.parent.view.paste_with_outcome("parent", 1),
        Ok(TransactionOutcome::Proposed(_))
    ));
    assert!(!s.child.view.has_pending_host_proposals());
    s.focus_child();
    assert!(matches!(
        s.child.view.paste_with_outcome("child", 2),
        Ok(TransactionOutcome::Proposed(_))
    ));
    let store = s.store.clone();
    let key = s.parent.view.document_key();
    let parent = s.parent.view.view_key();
    assert_eq!(store.borrow().document(key).unwrap().proposals().len(), 2);
    s.close();
    let store = store.borrow();
    let mut pending = store.document(key).unwrap().proposals();
    assert_eq!(pending.next().unwrap().source_view(), Some(parent));
    assert!(pending.next().is_none());
}

#[test]
fn sticky_clips_peek_in_both_orders() {
    let mut previous = None;
    for sticky_first in [false, true] {
        let mut s = Scene::new(false, false, SettlementMode::Standalone);
        let v = &mut s.parent.view;
        if sticky_first {
            assert!(s.session.close(v));
        }
        v.add_layer(StickyScrollLayer::default());
        if sticky_first {
            s.session =
                InlinePeekSession::open(v, 4, Default::default(), Default::default()).unwrap();
        }
        v.set_scope_headers(Some(ScopeHeaderIndex::from_headers(
            v.rope().id(),
            [ScopeHeader::new(0, 40, ScopeHeaderKind::Function)],
        )));
        s.sync();
        let original = s.rect();
        let code = s.parent.view.snapshot().regions().code_rect;
        let mut observed = vec![];
        for offset in [32., 8., -170.] {
            s.parent
                .view
                .set_scroll(0., f64::from(original.y - code.y - offset));
            s.sync();
            let f = s.parent.view.snapshot();
            let clip = f.interactive_code_rect();
            assert!(f.top_occlusion_px() > 0.);
            let content = s.session.peek_content_rect(f);
            let actions: Vec<_> = f
                .overlay_hits()
                .iter()
                .filter(|r| s.session.handle().decode_hit_action(r.action()).is_some())
                .map(|r| r.bounds())
                .collect();
            assert!(actions.iter().all(|r| r.y >= clip.y));
            if offset == 32. {
                assert_eq!(actions.len(), 3);
                assert_eq!(actions[0].y, clip.y);
            }
            if offset == 8. {
                assert_eq!(content.unwrap().y, clip.y);
                assert!(actions.is_empty());
            }
            if offset < 0. {
                assert!(content.is_none() && !s.visible);
                assert!(actions.is_empty());
            }
            observed.push((clip, content, actions));
            if !sticky_first && offset == 8. {
                let list = s.draw();
                render::render(
                    "inline_peek_occlusion.png",
                    SIZE[0],
                    SIZE[1],
                    &list,
                    &s.cache,
                );
            }
        }
        if let Some(first) = previous {
            assert_eq!(first, observed);
        }
        previous = Some(observed);
    }
}
#[test]
fn sync_suspends_folded_and_offscreen_children_and_recovers_focus() {
    for folded in [false, true] {
        let mut s = Scene::new(false, false, SettlementMode::Standalone);
        s.focus_child();
        let node = s.child.bridge.node();
        let r = s.rect();
        let press = InputEvent::PointerDown {
            id: PointerId::Mouse,
            point: [r.x + 5., r.y + 10.],
            button: fret_core::PointerButton::Primary,
        };
        assert!(matches!(
            s.child.dispatch(&mut s.ui, &press).1,
            Some(TextGesture::Press { .. })
        ));
        s.child
            .bridge
            .sync_wake(&s.ui.tree, s.ui.root, WakeDemand::ContinuousFrame);
        let stamp = s.ui.custom_ime().unwrap().input_stamp();
        s.child
            .bridge
            .apply_input(
                &mut s.child.view,
                TextInputRequest::SetMarkedText {
                    expected_target: stamp.target,
                    expected_content: stamp.content,
                    expected_composition: stamp.composition,
                    replace_range_utf16: None,
                    text: "preedit".into(),
                    relative_selection_utf16: [7, 7],
                    clauses: vec![],
                },
            )
            .unwrap();
        s.sync();
        assert!(s.ui.custom_ime().unwrap().is_composing());
        let fold = FoldRange::new(2, 7);
        if folded {
            s.parent.view.toggle_fold_range(fold);
        } else {
            s.parent.view.set_scroll(0., 500.);
        }
        s.sync();
        s.sync();
        assert!(!s.visible);
        assert!(s.child.view.active_preedit().is_none());
        assert!(s.ui.tree.pointer_capture(PointerId::Mouse).is_none());
        assert_eq!(s.ui.tree.focused(), Some(s.parent.bridge.node()));
        assert_eq!(s.ui.custom_ime().unwrap().node(), s.parent.bridge.node());
        assert!(!s.access.retain_custom_text(&s.ui.tree, node, &s.child.view));
        assert_eq!(
            s.ui.tree.surface_wake_demand(s.ui.root, 0).demand,
            WakeDemand::Parked
        );
        if folded {
            s.parent.view.toggle_fold_range(fold);
        } else {
            s.parent.view.set_scroll(0., 0.);
        }
        s.sync();
        assert!(s.visible);
        s.focus_child();
        assert_eq!(s.rect(), r);
    }
}
#[test]
fn closing_with_disabled_or_removed_parent_restores_eligible_sibling() {
    use fret_core::semantics::{SemanticsFlags, SemanticsNode};
    for removed in [false, true] {
        let mut s = Scene::new(false, false, SettlementMode::Standalone);
        s.focus_child();
        let parent = s.parent.bridge.node();
        let fallback =
            s.ui.tree
                .spawn_child(
                    s.ui.root,
                    NodeKind::Box,
                    NodeStyle::default().with(|n| n.focus_mode = FocusMode::All),
                )
                .unwrap();
        if removed {
            assert!(s.ui.tree.remove_subtree(parent));
        } else {
            s.ui.tree
                .node_mut(parent)
                .unwrap()
                .set_semantics(Some(
                    SemanticsNode::default().with(|n| n.flags = SemanticsFlags::DISABLED),
                ))
                .unwrap();
        }
        s.sync();
        s.sync();
        assert_eq!(s.ui.tree.focused(), Some(fallback));
        assert!(s.ui.custom_ime().is_none());
        assert!(s.ui.tree.occupant_id(s.child.bridge.node()).is_none());
        assert!(!s.session.is_open(&s.parent.view));
    }
}
#[test]
fn ancestor_receives_only_final_wheel_remainder_and_popup_keeps_vertical_delta() {
    let mut s = Scene::new(false, false, SettlementMode::Standalone);
    s.focus_child();
    s.ui.tree
        .node_mut(s.ui.root)
        .unwrap()
        .edit_style(|n| {
            n.overflow_x = Overflow::Scroll;
            n.overflow_y = Overflow::Scroll;
        })
        .unwrap();
    s.ui.tree
        .spawn_child(
            s.ui.root,
            NodeKind::Box,
            NodeStyle::default().with(|n| {
                n.flex_shrink = 0.;
                n.width = Length::Px(3000.);
                n.height = Length::Px(3000.);
                n.position = Position::Absolute;
                n.pointer_filter = fret_core::PointerFilter::IgnoreTree;
            }),
        )
        .unwrap();
    s.child.view.start_completion(CompletionSession::new(
        vec![
            CompletionItem::new("one", CompletionKind::Text),
            CompletionItem::new("two", CompletionKind::Text),
        ],
        "",
    ));
    s.sync();
    let r = s.child.view.snapshot().completion_bounds().unwrap();
    let point = [r.x + 5., r.y + 5.];
    let wheel = |point, delta| InputEvent::Wheel {
        id: PointerId::Mouse,
        point,
        delta,
        modifiers: Default::default(),
    };
    let (_, rest, last) = s.wheel(&wheel(point, [0., 30.]), point);
    assert_eq!(rest, [0.; 2]);
    assert_eq!(last, rest);
    assert_eq!(s.child.view.completion().unwrap().selected_index(), 1);
    assert_eq!(s.ui.tree.scroll_offset(s.ui.root), [0.; 2]);
    let r = s.rect();
    let point = [r.x + 10., r.y + 5.];
    let (delta, rest, last) = s.wheel(&wheel(point, [15., 1200.]), point);
    assert!(last[1] > 0. && last[1] < rest[1] && rest[1] < delta[1]);
    assert_eq!(last[0], 15.);
    assert_eq!(s.ui.tree.scroll_offset(s.ui.root), last);
}
#[test]
fn trackpad_phases_route_through_both_editors() {
    use fret_core::ScrollPhase::*;
    for end in [Ended, Cancelled] {
        let mut s = Scene::new(false, false, SettlementMode::Standalone);
        s.focus_child();
        let r = s.rect();
        let point = [r.x + 30., r.y + 30.];
        for (phase, delta) in [(Started, [2., 10.]), (Moved, [4., 120.]), (end, [0., 0.])] {
            let event = InputEvent::TrackpadScroll {
                id: PointerId::Mouse,
                phase,
                point,
                delta,
                modifiers: Default::default(),
            };
            let (offered, _, remaining) = s.wheel(&event, point);
            assert_eq!(offered, delta);
            assert_eq!(remaining, [delta[0], 0.]);
        }
        assert_eq!(
            s.parent.view.scroll_offset().1 + s.child.view.scroll_offset().1,
            130.
        );
    }
}
#[test]
fn host_publication_retires_old_accesskit_actions_before_node_reuse() {
    use accesskit::{Action, ActionData, ActionRequest};
    use fret_a11y::ActionResult;
    let mut s = Scene::new(false, false, SettlementMode::Standalone);
    s.focus_child();
    assert!(!s.draw().commands().is_empty());
    let node = s.child.bridge.node();
    let tree_id = s.ui.accessibility_tree_id();
    let old = s.access.published_id(node).unwrap();
    let request = |id| ActionRequest {
        target_tree: tree_id,
        target_node: id,
        action: Action::ReplaceSelectedText,
        data: Some(ActionData::Value("x".into())),
    };
    assert!(matches!(
        s.access.action(&mut s.ui.tree, request(old)),
        ActionResult::CustomText(..)
    ));
    let bridge = std::mem::replace(&mut s.child.bridge, TextSurfaceHostBridge::new(node));
    bridge.retire(&mut s.ui, &mut s.child.view);
    assert!(s.ui.custom_ime().is_none());
    assert!(s.ui.tree.focused().is_none());
    assert!(!s.access.retain_custom_text(&s.ui.tree, node, &s.child.view));
    s.access
        .begin_custom_text_publish(&s.ui.tree, s.ui.root, tree_id);
    DualApp {
        parent: Some(&mut s.parent),
        child: None,
    }
    .publish_custom_text_a11y(SurfaceId::ROOT, &s.ui, &mut s.cache, &mut s.access);
    s.access.finish_custom_text_publish();
    assert_eq!(
        s.access.action(&mut s.ui.tree, request(old)),
        ActionResult::Ignored
    );
    let _ = s.access.update(
        &s.ui.tree,
        s.ui.root,
        &mut s.cache,
        GraftTarget { tree_id, scale: 1. },
    );
    s.child.bridge.mount(&mut s.ui.tree);
    s.child.view.mount_overlay(node);
    s.child.view.attach_input(TextTargetStamp::new(
        3,
        1,
        s.ui.tree.seat_stamp(SeatId::PRIMARY),
    ));
    s.focus_child();
    let new = s.access.published_id(node).unwrap();
    assert_ne!(old, new);
    assert_eq!(
        s.access.action(&mut s.ui.tree, request(old)),
        ActionResult::Ignored
    );
    assert!(matches!(
        s.access.action(&mut s.ui.tree, request(new)),
        ActionResult::CustomText(..)
    ));
}

#[test]
fn actions_expire_before_relayout_on_retarget_and_view_close() {
    let mut scene = Scene::new(false, false, SettlementMode::Standalone);
    let handle = scene.session.handle();
    let v = &mut scene.parent.view;
    let action = v.snapshot().overlay_hits()[0].action();
    assert!(handle.decode_hit_action(action).is_some());
    let document = v.attachment();
    v.attach_input(TextTargetStamp::new(91, 2, Default::default()));
    assert!(document.is_current());
    assert_eq!(handle.decode_hit_action(action), None);
    v.prepare_frame(
        scene.ui.tree.bounds(scene.parent.bridge.node()).unwrap(),
        &mut scene.cache,
    );
    let action = v.snapshot().overlay_hits()[0].action();
    assert!(handle.decode_hit_action(action).is_some());
    assert!(scene.store.borrow_mut().close_view(v.view_key()));
    assert_eq!(handle.decode_hit_action(action), None);
}

#[test]
fn privacy_and_surface_retirement_revoke_published_actions_with_live_view() {
    for retire in [false, true] {
        let mut scene = Scene::new(false, false, SettlementMode::Standalone);
        let handle = scene.session.handle();
        let v = &mut scene.parent.view;
        let action = v.snapshot().overlay_hits()[0].action();
        let document = v.attachment();
        assert!(handle.decode_hit_action(action).is_some());
        if retire {
            v.retire_surface();
            assert!(!document.is_current());
        } else {
            v.set_protected(true);
        }
        assert!(scene.store.borrow().view(v.view_key()).is_some());
        assert!(v.snapshot().overlay_hits().is_empty());
        assert_eq!(handle.decode_hit_action(action), None);
    }
}

#[test]
fn deleting_anchor_line_retires_child_and_unsettled_proposal() {
    let mut s = Scene::new(false, false, SettlementMode::HostSettled);
    s.focus_child();
    let child = s.child.view.view_key();
    let doc = s.child.view.document_key();
    assert!(matches!(
        s.child.view.paste_with_outcome("proposal", 1),
        Ok(TransactionOutcome::Proposed(_))
    ));
    assert_eq!(s.store.borrow().document(doc).unwrap().proposals().len(), 1);
    let r = s.parent.view.rope().line_range(4).unwrap();
    assert_eq!(s.parent.view.rope().byte_at(r.end - 1), Some(b'\n'));
    let changes = ChangeSet::from_edits(
        s.parent.view.rope().len_bytes(),
        [TextEdit::delete(r.start, r.end)],
    )
    .unwrap();
    s.store
        .borrow_mut()
        .sync_host_authoritative(s.parent.view.document_key(), changes, 1)
        .unwrap();
    s.sync();
    assert!(!s.visible && !s.session.is_open(&s.parent.view));
    assert!(!s.session.close(&mut s.parent.view));
    assert!(s.parent.view.snapshot().bands().is_empty());
    assert!(s.ui.tree.occupant_id(s.child.bridge.node()).is_none());
    assert!(s.store.borrow().view(child).is_none());
    assert_eq!(s.store.borrow().document(doc).unwrap().proposals().len(), 0);
    assert!(!s.child.view.has_pending_host_proposals());
}

#[derive(Default)]
struct Counter(usize);
impl fret_core::paint::PaintOverlay for Counter {
    fn bounds(&self, _: fret_core::NodeId, bounds: Rect) -> Option<Rect> {
        Some(bounds)
    }
    fn paint(&mut self, _: &UiTree, _: fret_core::paint::PaintOverlayContext, _: &mut DrawList) {
        self.0 += 1;
    }
}
#[test]
fn clean_frames_register_legacy_overlays_without_repainting() {
    #[derive(Default)]
    struct Legacy {
        registration: usize,
        legacy: usize,
        painter: Counter,
    }
    impl HostApp for Legacy {
        fn paint_overlays<'a>(&'a mut self, _: SurfaceId, _: &mut PaintOverlayMux<'a>) {
            self.registration += 1;
        }
        fn paint_overlay(
            &mut self,
            _: SurfaceId,
        ) -> Option<&mut dyn fret_core::paint::PaintOverlay> {
            self.legacy += 1;
            Some(&mut self.painter)
        }
    }
    let mut s = Scene::new(false, false, SettlementMode::Standalone);
    let mut app = Legacy::default();
    let mut input = fret_data::frame::SurfaceFrameInput::new(
        s.ui.root,
        ViewportMetrics::new(SIZE.map(|n| n as f32)),
        1.,
        0.,
    );
    for (i, dirty) in [true, false, false, true].into_iter().enumerate() {
        input.force_extract = dirty;
        let before = app.painter.0;
        let frame =
            s.ui.step_with_app(SurfaceId::ROOT, input, &mut s.cache, &mut app)
                .unwrap();
        assert_eq!(frame.repainted, dirty);
        assert_eq!((app.registration, app.legacy), (i + 1, i + 1));
        assert_eq!(app.painter.0 > before, dirty);
    }
}
#[test]
fn warmed_multi_overlay_repaint_allocates_nothing() {
    struct App {
        painters: Vec<(fret_core::NodeId, Counter)>,
        duplicate: Counter,
        excess: Counter,
        second_fallback: Counter,
    }
    impl HostApp for App {
        fn paint_overlays<'a>(&'a mut self, _: SurfaceId, mux: &mut PaintOverlayMux<'a>) {
            let first = self.painters[0].0;
            for (i, (node, painter)) in self.painters.iter_mut().enumerate() {
                if i < PaintOverlayMux::INLINE_CAPACITY {
                    assert!(mux.push(*node, painter));
                } else {
                    assert!(!mux.push(*node, &mut self.excess));
                    assert!(mux.set_fallback(painter));
                    assert!(!mux.set_fallback(&mut self.second_fallback));
                    break;
                }
            }
            assert!(!mux.push(first, &mut self.duplicate));
        }
    }
    assert_eq!(PaintOverlayMux::INLINE_CAPACITY, 8);
    for count in [3, 8, 9] {
        let mut s = Scene::new(false, false, SettlementMode::Standalone);
        let mut nodes = vec![s.ui.root, s.parent.bridge.node(), s.child.bridge.node()];
        while nodes.len() < count {
            nodes.push(
                s.ui.tree
                    .spawn_child(
                        s.ui.root,
                        NodeKind::Box,
                        NodeStyle::default().with(|style| {
                            style.width = Length::Px(10.);
                            style.height = Length::Px(10.);
                            style.position = Position::Absolute;
                        }),
                    )
                    .unwrap(),
            );
        }
        let mut app = App {
            painters: nodes
                .into_iter()
                .map(|node| (node, Counter::default()))
                .collect(),
            duplicate: Counter::default(),
            excess: Counter::default(),
            second_fallback: Counter::default(),
        };
        let mut input = fret_data::frame::SurfaceFrameInput::new(
            s.ui.root,
            ViewportMetrics::new(SIZE.map(|n| n as f32)),
            1.,
            0.,
        );
        input.force_extract = true;
        let mut repaint = || {
            assert!(
                s.ui.step_with_app(SurfaceId::ROOT, input, &mut s.cache, &mut app)
                    .unwrap()
                    .repainted
            )
        };
        for _ in 0..4 {
            repaint();
        }
        let stats = allocation_counter::measure(|| {
            for _ in 0..8 {
                repaint();
            }
        });
        for (_, count) in app.painters {
            assert_eq!(count.0, 12);
        }
        assert_eq!(stats.bytes_total, 0, "{stats:?}");
    }
}
