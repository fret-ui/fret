//! Public host integration with independent views and a shared document authority.
#![forbid(unsafe_code)]
use fret_core::{WakeDemand, paint::EditorPaintContext, text::TextLayoutCache};
use fret_editor::*;
use fret_render::{DrawList, Rect};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[path = "seams/transactions.rs"]
mod transactions;

fn band(id: u64, owner: u64, p: BlockPlacement, height: f32) -> BlockBand {
    BlockBand::new(BlockId::new(id), BlockOwnerId::new(owner), p, height).unwrap()
}
fn bounds() -> Rect {
    Rect::new(12., 25., 640., 600.)
}
fn padding(id: u64, line: usize, height: f32) -> BlockBand {
    band(id, 1, BlockPlacement::BeforeLine(line), height).with_kind(BlockBandKind::AlignmentPadding)
}
#[test]
fn stacked_placements_and_viewport_inside_peek() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut store = EditorStore::new();
    let doc = store.open_document("a\nb", SettlementMode::Standalone);
    let views = [store.open_view(doc).unwrap(), store.open_view(doc).unwrap()];
    let store = Rc::new(RefCell::new(store));
    let mut panes = views.map(|key| EditorView::from_store(store.clone(), key).unwrap());
    for pane in &mut panes {
        use BlockPlacement::*;
        for b in [
            band(4, 4, DocumentStart, 13.),
            band(3, 3, BeforeLine(0), 1200.),
            band(2, 2, BeforeLine(0), 22.),
            padding(1, 0, 40.).with_order(1),
            band(5, 4, AfterLine(1), 16.),
            band(6, 4, DocumentEnd, 27.),
        ] {
            assert!(pane.upsert_block_band(b));
        }
        let f = pane.prepare_frame(bounds(), &mut cache);
        assert_eq!(
            f.bands()
                .iter()
                .map(|b| b.band().id().get())
                .collect::<Vec<_>>(),
            [4, 2, 3]
        );
        let row = f.row_height(0).unwrap();
        assert_eq!(row.content_bands_before(), 1235.);
        assert_eq!(row.alignment_padding_before(), 40.);
        let generation = f.layout_generation();
        pane.set_scroll(0., 250.);
        let f = pane.prepare_frame(bounds(), &mut cache);
        assert!(f.layout_generation() > generation);
        assert_eq!(f.bands().len(), 1);
        let peek = f.bands()[0];
        assert_eq!(peek.rect().height, 1200.);
        assert_eq!(peek.rect().y, bounds().y + 35. - 250.);
        assert_eq!(peek.clipped_rect(), f.regions().code_rect);
        assert_eq!(f.hit_test([260., 250.]), EditorViewHit::Outside);
        pane.set_scroll(0., 10000.);
        let f = pane.prepare_frame(bounds(), &mut cache);
        assert_eq!(f.bands().last().unwrap().band().placement(), DocumentEnd);
        assert_eq!(f.row_height(1).unwrap().content_bands_after(), 43.);
    }
    panes[0].clear_owner_bands(BlockOwnerId::new(4));
    assert_eq!(panes[1].block_bands(BlockOwnerId::new(4)).count(), 3);
}
#[test]
fn resident_two_pane_scroll_is_sparse_and_allocation_free() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut draw = DrawList::new();
    let text = "let n = 3;\n".repeat(100_000);
    let mut panes = [0, 1].map(|_| EditorView::from_text(text.trim_end()));
    for v in &mut panes {
        assert_eq!(v.rope().line_count(), 100_000);
        v.prepare_frame(bounds(), &mut cache);
        let bands = (0..2500)
            .map(|i| padding(i as u64, i * 10 + 10, 14.))
            .collect();
        assert!(v.replace_owner_bands(BlockOwnerId::new(1), bands));
        assert!(v.upsert_block_band(band(3000, 2, BlockPlacement::AfterLine(50010), 12.)));
        while v.advance_background_work(StepBudget::UNLIMITED) {}
    }
    let mut scroll = || {
        for offset in [0., 24., 52., 96., 62., 8.] {
            for v in &mut panes {
                let y = v.viewport().extents().line_offset(50000);
                v.set_scroll(0., y + offset);
                draw.clear();
                v.paint(bounds(), 1., &mut cache, &mut draw);
                let t = v.snapshot().telemetry();
                assert!((1..=80).contains(&t.visited_bands()));
                assert_eq!(t.extent_rebuilds(), 0);
                assert_eq!(v.wake_demand(0), WakeDemand::Parked);
            }
        }
    };
    scroll();
    let alloc = allocation_counter::measure(scroll);
    assert_eq!(alloc.bytes_total, 0);
    for v in &panes {
        assert_eq!(v.snapshot().telemetry().paragraph_misses(), 0);
    }
}
#[test]
fn intrinsic_wrap_height_and_reading_anchor_survive_padding() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = EditorView::new(
        &format!("{}\n{}", "hello world ".repeat(22), "row\n".repeat(150)),
        EditorViewConfig::default().with(|c| c.word_wrap = true),
        EditorTheme::dark(),
    );
    let f = v.prepare_frame(bounds(), &mut cache);
    let h = f.row_height(0).unwrap().natural_content();
    let rebuilds = f.telemetry().extent_rebuilds();
    assert!(h > v.viewport().extents().default_line_height());
    assert!(v.upsert_block_band(band(3, 3, BlockPlacement::BeforeLine(70), 16.)));
    let byte = v.rope().line_start_byte(70).unwrap();
    let estimated = v
        .byte_rect(byte, VisualAffinity::Downstream, &mut cache)
        .unwrap();
    assert_eq!(
        estimated.y,
        bounds().y + v.viewport().extents().line_offset(70) as f32 + 16.
    );
    v.set_scroll(0., v.viewport().extents().line_offset(70) + 17.);
    let origin = v
        .prepare_frame(bounds(), &mut cache)
        .byte_rect(byte, VisualAffinity::Downstream)
        .unwrap()
        .y;
    for pad in [40., 20., 60., 20.] {
        assert!(v.replace_owner_bands(
            BlockOwnerId::new(1),
            vec![padding(1, 0, pad), padding(2, 70, pad)]
        ));
        assert_eq!(v.viewport().extents().line_height(0), h + pad);
        let f = v.prepare_frame(bounds(), &mut cache);
        assert_eq!(
            f.byte_rect(byte, VisualAffinity::Downstream).unwrap().y,
            origin
        );
        assert_eq!(f.telemetry().extent_rebuilds(), rebuilds);
    }
    v.set_scroll(0., 0.);
    let row = v.prepare_frame(bounds(), &mut cache).row_height(0).unwrap();
    assert!(row.measured());
    assert_eq!(row.natural_content(), h);
    assert_eq!(row.intrinsic_height(), h);
}
#[test]
fn joining_lines_preserves_distinct_bands_and_fold_policy() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = EditorView::from_text("a\nb\nc");
    for i in 0..3 {
        assert!(v.upsert_block_band(
            band(i, 4, BlockPlacement::BeforeLine(i as usize), 9.).with_hide_when_folded(i != 2)
        ));
    }
    v.toggle_fold_range(FoldRange::new(0, 2));
    assert_eq!(v.prepare_frame(bounds(), &mut cache).bands().len(), 2);
    v.toggle_fold_range(FoldRange::new(0, 2));
    let edit = ChangeSet::from_edits(5, [TextEdit::delete(1, 2)]).unwrap();
    v.apply_change_set(
        &edit,
        SelectionSet::default(),
        0,
        HistoryGroupKind::Isolated,
    )
    .unwrap();
    let f = v.prepare_frame(bounds(), &mut cache);
    assert_eq!(f.bands().len(), 3);
    assert_eq!(f.row_height(0).unwrap().content_bands_before(), 18.);
    assert!(v.remove_block_band(BlockId::new(1)));
    assert_eq!(v.block_bands(BlockOwnerId::new(4)).count(), 2);
}
struct Chrome;
impl EditorLayer for Chrome {
    fn pass(&self) -> EditorLayerPass {
        EditorLayerPass::ForegroundOverlay
    }
    fn paint(&self, _: &PreparedViewportSnapshot, _: &mut EditorPaintContext<'_>) {}
    fn hit_regions(&self, _: &PreparedViewportSnapshot, out: &mut Vec<OverlayHitRegion>) {
        for (id, z) in [(1, 9), (2, 9), (3, 1)] {
            out.push(OverlayHitRegion::new(
                OverlayHitId::new(id),
                bounds(),
                OverlayActionId::new(id),
                z,
            ));
        }
    }
}
impl GutterColumn for Chrome {
    fn width(&self, _: &PreparedViewportSnapshot) -> f32 {
        12.
    }
    fn paint(&self, _: &PreparedViewportSnapshot, _: Rect, _: &mut EditorPaintContext<'_>) {}
}
struct Ticks(Rc<Cell<usize>>);
impl OverviewContributor for Ticks {
    fn is_dynamic(&self) -> bool {
        false
    }
    fn contribute(&self, _: &PreparedViewportSnapshot, out: &mut Vec<OverviewMarker>) {
        self.0.set(self.0.get() + 1);
        out.push(OverviewMarker::new(0, DiagnosticSeverity::Warning));
    }
}
fn snippet() -> CompletionSession {
    CompletionSession::new(
        vec![CompletionItem::snippet("call", "fn ${1:name}(${2:x})$0")],
        "",
    )
}
#[test]
fn frozen_reverse_z_precedes_selection_preedit_and_snippet_retirement() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = EditorView::from_text(&"\n".repeat(80));
    let left = v.prepare_frame(bounds(), &mut cache).regions().code_rect.x;
    let layer = v.add_layer(Chrome);
    let column = v.add_gutter_column(Chrome);
    let calls = Rc::new(Cell::new(0));
    let track = v.add_overview_contributor(Ticks(calls.clone()));
    v.start_completion(snippet());
    let popup = v
        .prepare_frame(bounds(), &mut cache)
        .completion_bounds()
        .unwrap();
    assert!(v.hit_test_overlay([popup.x + 5., popup.y + 5.]).is_none());
    assert!(v.handle_ide_key(IdeKey::Tab, 1, 0).unwrap());
    assert!(v.snippet_active());
    let at = v.selection().primary().from();
    v.ime_set_preedit(Some(ActivePreedit::new(at, "中", 0..3)))
        .unwrap();
    let selection = v.selection().clone();
    v.prepare_frame(bounds(), &mut cache);
    let point = [200., 80.];
    let hit = v.hit_test_overlay(point).unwrap();
    assert_eq!(hit.id().get(), 2);
    assert_eq!(v.snapshot().hit_test(point), EditorViewHit::Overlay(hit));
    let result = v.pointer_down(point, 1, EditorModifiers::default(), 0, &mut cache);
    assert!(result.handled);
    assert_eq!(result.overlay_action, Some(hit.action()));
    assert_eq!(v.selection(), &selection);
    assert!(v.snippet_active() && v.active_preedit().is_some());
    let count = calls.get();
    v.scroll_by(0., 40.);
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(calls.get(), count);
    v.invalidate_overview_cache();
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(calls.get(), count + 1);
    assert!(v.remove_layer(layer) && !v.remove_layer(layer));
    assert!(v.remove_gutter_column(column) && !v.remove_gutter_column(column));
    assert!(v.remove_overview_contributor(track) && !v.remove_overview_contributor(track));
    let f = v.prepare_frame(bounds(), &mut cache);
    assert!(f.overlay_hits().is_empty() && f.overview_markers().is_empty());
    assert_eq!(f.regions().code_rect.x, left);
}
#[path = "seams/geometry.rs"]
mod geometry;
#[path = "seams/routing.rs"]
mod routing;
