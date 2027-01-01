use super::*;
use fret_core::{
    NodeId, NodeKind, NodeStyle, UiTree,
    layout::{FlexDirection, LayoutPass, Length, Overflow, ViewportMetrics},
    paint::{PaintOverlay, PaintOverlayContext, extract_draw_list_with_overlay},
};
use fret_render::{ClipShape, Color, DrawCmd};
struct Panes([EditorView; 2]);
impl PaintOverlay for Panes {
    fn bounds(&self, n: NodeId, b: Rect) -> Option<Rect> {
        self.0.iter().find_map(|v| PaintOverlay::bounds(v, n, b))
    }
    fn paint(&mut self, tree: &UiTree, c: PaintOverlayContext, out: &mut DrawList) {
        for v in &mut self.0 {
            PaintOverlay::paint(v, tree, c, out);
        }
    }
}
struct Ribbon(EditorLayerPass, u8, i32);
fn ink(id: u8) -> Color {
    Color::from_srgb8(223, id, 97, 255)
}
fn ribbon(f: &PreparedViewportSnapshot) -> Rect {
    let b = f.regions().surface_bounds;
    Rect::new(b.x + 85., b.y, 125., 42.)
}
impl EditorLayer for Ribbon {
    fn pass(&self) -> EditorLayerPass {
        self.0
    }
    fn paint(&self, f: &PreparedViewportSnapshot, ctx: &mut EditorPaintContext<'_>) {
        ctx.fill_rect(ribbon(f), ink(self.1));
    }
    fn wheel(&mut self, _: OverlayHitRegion, delta: [f32; 2]) -> [f32; 2] {
        delta.map(|d| d * 0.5)
    }
    fn hit_regions(&self, f: &PreparedViewportSnapshot, out: &mut Vec<OverlayHitRegion>) {
        out.push(OverlayHitRegion::new(
            OverlayHitId::new(self.1.into()),
            ribbon(f),
            OverlayActionId::new(self.1.into()),
            self.2,
        ));
    }
}
#[test]
fn sibling_nodes_share_draw_stream_clip_and_reverse_paint_order() {
    let mut tree = UiTree::default();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(600.);
            s.height = Length::Px(250.);
            s.flex_direction = FlexDirection::Row;
            s.overflow_y = Overflow::Scroll;
        }),
    );
    let nodes: [_; 2] = std::array::from_fn(|_| {
        tree.spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(300.);
                s.height = Length::Px(450.);
                s.flex_shrink = 0.;
            }),
        )
        .unwrap()
    });
    tree.layout(LayoutPass::new(ViewportMetrics::new([600., 250.])));
    assert!(tree.scroll_limit(root)[1] > 0.);
    assert_ne!(nodes[0], nodes[1]);
    let mut s = EditorStore::new();
    let d = s.open_document("abcdefghij\nsecond", SettlementMode::Standalone);
    let keys = nodes.map(|_| s.open_view(d).unwrap());
    assert_ne!(keys[0], keys[1]);
    let store = Rc::new(RefCell::new(s));
    let mut panes = Panes(keys.map(|k| EditorView::from_store(store.clone(), k).unwrap()));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut out = DrawList::new();
    let handles = nodes.map(|node| {
        let i = usize::from(node == nodes[1]);
        let v = &mut panes.0[i];
        v.mount_overlay(node);
        let base = i as u8 * 10;
        v.add_layer(Ribbon(EditorLayerPass::ForegroundOverlay, base + 2, 100));
        v.add_layer(Ribbon(EditorLayerPass::LineUnderlay, base + 1, 999));
        let top = v.add_layer(Ribbon(EditorLayerPass::ForegroundOverlay, base + 3, -10));
        v.prepare_frame(tree.bounds(node).unwrap(), &mut cache);
        top
    });
    extract_draw_list_with_overlay(
        &tree,
        root,
        &mut cache,
        &mut Default::default(),
        1.,
        &mut out,
        &mut panes,
    );
    let mut clips = Vec::new();
    let mut order = Vec::new();
    for cmd in out.commands() {
        match cmd {
            DrawCmd::PushClip(ClipShape::Box(c)) => clips.push(c.bounds),
            DrawCmd::PopClip => {
                clips.pop().unwrap();
            }
            DrawCmd::SdfQuad { bounds, fill, .. } => {
                for id in [1, 2, 3, 11, 12, 13] {
                    if *fill == ink(id) {
                        let i = usize::from(id > 10);
                        assert_eq!(clips.last(), tree.bounds(nodes[i]).as_ref());
                        assert_eq!(*bounds, ribbon(panes.0[i].snapshot()));
                        order.push(id);
                    }
                }
            }
            _ => {}
        }
    }
    assert!(clips.is_empty());
    assert_eq!(order, [1, 2, 3, 11, 12, 13]);
    assert!(!out.glyphs().is_empty());
    for i in 0..2 {
        let point = [100. + 300. * i as f32, 8.];
        assert!(panes.0[1 - i].hit_test_overlay(point).is_none());
        let v = &mut panes.0[i];
        let hit = v.hit_test_overlay(point).unwrap();
        assert_eq!(hit.layer(), Some(handles[i]));
        assert_eq!(
            hit.publication_generation(),
            v.snapshot().layout_generation()
        );
        v.pointer_down(
            point,
            1,
            EditorModifiers::new(false, false, true),
            0,
            &mut cache,
        );
        assert_eq!(v.captured_overlay(), Some(hit));
        let selection = v.selection().clone();
        assert_eq!(
            v.pointer_move([0., 900.], &mut cache).overlay_action,
            Some(hit.action())
        );
        assert_eq!(v.selection(), &selection);
        assert_eq!(v.release_pointer().unwrap().id(), hit.id());
        v.pointer_down(point, 1, Default::default(), 0, &mut cache);
        assert!(v.remove_layer(handles[i]));
        assert!(v.captured_overlay().is_none());
        assert_ne!(v.hit_test_overlay(point).unwrap().layer(), Some(handles[i]));
        v.pointer_move([0., 90.], &mut cache);
        assert_eq!(v.selection(), &selection);
        let r = v
            .byte_rect(0, VisualAffinity::Downstream, &mut cache)
            .unwrap();
        v.pointer_down([r.x + 0.1, r.y + 2.], 1, Default::default(), 0, &mut cache);
        v.pointer_move(point, &mut cache);
        assert!(!v.selection().primary().is_collapsed());
        v.pointer_up();
        store.borrow_mut().close_view(keys[i]);
        assert!(v.hit_test_overlay(point).is_none());
    }
}
struct ViewportTick;
impl OverviewContributor for ViewportTick {
    fn contribute(&self, f: &PreparedViewportSnapshot, out: &mut Vec<OverviewMarker>) {
        out.push(OverviewMarker::new(
            f.scroll_offset().1 as usize,
            DiagnosticSeverity::Error,
        ));
    }
}
#[test]
fn standalone_and_snapshot_minimap_track_data_and_dynamic_geometry() {
    let mut v = EditorView::from_text(&"abc\n".repeat(200));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut out = DrawList::new();
    v.prepare_frame(bounds(), &mut cache);
    let calls = Rc::new(Cell::new(0));
    let h = v.add_overview_contributor(Ticks(calls.clone()));
    let r = Rect::new(0., 0., 100., 200.);
    v.paint_minimap(r, 1., &mut out);
    assert_eq!(calls.get(), 1);
    assert_eq!(v.snapshot().overview_markers().len(), 1);
    v.set_diagnostics(
        RangeSet::default(),
        vec![OverviewMarker::new(2, DiagnosticSeverity::Error)],
    );
    out.clear();
    v.paint_minimap(r, 1., &mut out);
    assert_eq!(calls.get(), 2);
    assert_eq!(v.snapshot().overview_markers().len(), 2);
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(calls.get(), 2);
    v.remove_overview_contributor(h);
    v.add_overview_contributor(ViewportTick);
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(v.snapshot().overview_markers()[0].line, 0);
    v.set_scroll(0., 50.);
    v.paint_minimap(r, 1., &mut out);
    assert_eq!(v.snapshot().overview_markers()[1].line, 50);
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(v.snapshot().overview_markers()[1].line, 50);
}

#[test]
fn attachment_and_retirement_revoke_captured_hits_and_paint_slot() {
    use fret_core::text::{TextInputTarget, TextTargetStamp};
    let mut tree = UiTree::new();
    let node = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(600.);
            s.height = Length::Px(300.);
        }),
    );
    tree.layout(LayoutPass::new(ViewportMetrics::new([600., 300.])));
    let mut old = EditorView::from_text("old");
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let b = tree.bounds(node).unwrap();
    old.mount_overlay(node);
    old.add_layer(Ribbon(EditorLayerPass::ForegroundOverlay, 9, 1));
    old.prepare_frame(b, &mut cache);
    let press = old.pointer_down([100., 10.], 1, Default::default(), 0, &mut cache);
    assert_eq!(
        press.press_owner,
        PointerPressOwner::Overlay(OverlayActionId::new(9))
    );
    assert!(old.captured_overlay().is_some());
    old.attach_input(TextTargetStamp::new(77, 2, Default::default()));
    assert!(old.captured_overlay().is_none() && old.snapshot().overlay_hits().is_empty());
    old.prepare_frame(b, &mut cache);
    assert!(old.release_pointer().is_none());
    old.retire_surface();
    assert!(PaintOverlay::bounds(&old, node, b).is_none());
    let mut out = DrawList::new();
    old.paint_prepared(b, 1., &mut out);
    assert!(out.commands().is_empty());
    let mut next = EditorView::from_text("replacement");
    next.mount_overlay(node);
    next.prepare_frame(b, &mut cache);
    old.prepare_frame(b, &mut cache);
    let mut panes = Panes([old, next]);
    extract_draw_list_with_overlay(
        &tree,
        node,
        &mut cache,
        &mut Default::default(),
        1.,
        &mut out,
        &mut panes,
    );
    assert!(!out.glyphs().is_empty());
    assert!(
        !out.commands()
            .iter()
            .any(|cmd| matches!(cmd,DrawCmd::SdfQuad{fill,..} if *fill==ink(9)))
    );
}
#[test]
fn frozen_popup_and_overlay_consume_wheel_before_body() {
    let mut v = EditorView::from_text(&"x\n".repeat(100));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.add_layer(Ribbon(EditorLayerPass::ForegroundOverlay, 8, 1));
    v.start_completion(CompletionSession::new(
        vec![
            CompletionItem::snippet("x", "x"),
            CompletionItem::snippet("y", "y"),
        ],
        "",
    ));
    let popup = v
        .prepare_frame(bounds(), &mut cache)
        .completion_bounds()
        .unwrap();
    let point = [popup.x + 4., popup.y + 4.];
    assert_eq!(v.scroll_at(point, [0., 20.]), [0.; 2]);
    assert_eq!(v.completion().unwrap().selected_index(), 1);
    assert_eq!(v.scroll_offset().1, 0.);
    let press = v.pointer_down(point, 1, Default::default(), 1, &mut cache);
    assert_eq!(press.press_owner, PointerPressOwner::Completion);
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(v.scroll_at([120., 30.], [0., 20.]), [0.; 2]);
    assert_eq!(v.scroll_offset().1, 10.);
    assert_eq!(v.scroll_at([120., 30.], [0., -40.]), [0., -10.]);
}

#[test]
fn closed_view_returns_sanitized_wheel_before_frozen_overlay() {
    let mut store = EditorStore::new();
    let doc = store.open_document(&"x\n".repeat(100), SettlementMode::Standalone);
    let key = store.open_view(doc).unwrap();
    let store = Rc::new(RefCell::new(store));
    let mut v = EditorView::from_store(store.clone(), key).unwrap();
    v.add_layer(Ribbon(EditorLayerPass::ForegroundOverlay, 8, 1));
    let point = [120., 30.];
    assert!(
        v.prepare_frame(bounds(), &mut TextLayoutCache::with_bundled_fonts())
            .hit_test_overlay(point)
            .is_some()
    );
    store.borrow_mut().close_view(key);
    assert_eq!(v.scroll_at(point, [f32::NAN, 20.]), [0., 20.]);
    assert_eq!(v.scroll_offset(), (0., 0.));
}

#[test]
fn idle_prepare_updates_dynamic_overview_without_rebuilding_static_ticks() {
    struct LiveTick(Rc<Cell<usize>>);
    impl OverviewContributor for LiveTick {
        fn contribute(&self, _: &PreparedViewportSnapshot, out: &mut Vec<OverviewMarker>) {
            out.push(OverviewMarker::new(self.0.get(), DiagnosticSeverity::Error));
        }
    }
    let mut v = EditorView::from_text(&"x\n".repeat(100));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let line = Rc::new(Cell::new(1));
    let calls = Rc::new(Cell::new(0));
    v.add_overview_contributor(Ticks(calls.clone()));
    let handle = v.add_overview_contributor(LiveTick(line.clone()));
    for n in [1, 80, 3] {
        line.set(n);
        let f = v.prepare_frame(bounds(), &mut cache);
        assert_eq!(f.overview_markers()[1].line, n);
        assert_eq!(calls.get(), 1);
    }
    v.remove_overview_contributor(handle);
    let generation = v.prepare_frame(bounds(), &mut cache).layout_generation();
    let alloc = allocation_counter::measure(|| {
        assert_eq!(
            v.prepare_frame(bounds(), &mut cache).layout_generation(),
            generation
        );
    });
    assert_eq!(alloc.bytes_total, 0);
    assert_eq!(calls.get(), 2);
}
