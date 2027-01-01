use std::time::Instant;

use allocation_counter::measure;
use fret_core::{
    NodeId, NodeKind, NodeStyle, UiTree,
    layout::{FlexDirection, LayoutPass, Length, Overflow, ViewportMetrics},
    paint::{PaintCache, extract_draw_list_unobserved},
    text::{TextLayoutCache, TextStyle},
};
use fret_render::{Color, DrawList};

const ROWS: usize = 3_000;
const STEPS: usize = 24;
const SAMPLES: usize = 2 * STEPS;

fn eager_list() -> (UiTree, NodeId) {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Vw(100.0);
            style.height = Length::Vh(100.0);
            style.flex_direction = FlexDirection::Column;
        }),
    );
    tree.spawn_child(
        root,
        NodeKind::Box,
        NodeStyle::default().with(|style| style.height = Length::Px(32.0)),
    )
    .unwrap();
    let scroll = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Percent(100.0);
                style.flex_direction = FlexDirection::Column;
                style.flex_grow = 1.0;
                style.flex_basis = Length::Px(0.0);
                style.overflow_y = Overflow::Scroll;
            }),
        )
        .unwrap();
    let row = NodeStyle::default().with(|style| {
        style.height = Length::Px(24.0);
        style.flex_shrink = 0.0;
        style.text_color = Color::WHITE;
    });
    for index in 0..ROWS {
        let id = tree
            .spawn_child(
                scroll,
                NodeKind::Text(format!("Message {index}").into()),
                row.clone(),
            )
            .unwrap();
        tree.node_mut(id)
            .unwrap()
            .set_text_style(Some(
                TextStyle::default().with(|style| style.font_size = Length::Px(12.0)),
            ))
            .unwrap();
    }
    (tree, root)
}

fn run_layout(tree: &mut UiTree, text: &mut TextLayoutCache, size: [f32; 2]) {
    tree.layout(LayoutPass::new(ViewportMetrics::new(size)).with_text(text, 1.0));
    tree.clear_dirty();
}

fn text_cache(bytes: usize) -> TextLayoutCache {
    let mut text = TextLayoutCache::with_budget(bytes);
    assert_eq!(text.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    text
}

#[test]
fn eager_list_resize_matches_fresh_layout_at_all_sizes_without_reshaping() {
    let (mut tree, root) = eager_list();
    let mut text = text_cache(8 * 1024 * 1024);
    let (mut paint, mut list) = (PaintCache::new(), DrawList::new());
    let viewport = |step: usize| {
        let stride = step.min(SAMPLES - step) as u32;
        [
            (640 + 560 * stride / 24) as f32,
            (480 + 320 * stride / 24) as f32,
        ]
    };
    let mut frame = |tree: &mut UiTree, text: &mut TextLayoutCache, step| {
        run_layout(tree, text, viewport(step));
        extract_draw_list_unobserved(tree, root, text, &mut paint, 1.0, &mut list);
        assert!(!list.glyphs().is_empty());
        let stats = paint.last_stats();
        assert!(
            stats.visited_nodes() <= 120 && stats.culled_subtrees() >= 2950,
            "{stats:?}"
        );
    };
    for step in 0..SAMPLES {
        frame(&mut tree, &mut text, step);
    }

    text.track_reshapes(ROWS * 4);
    let mut measures = [(0, 0, 0); SAMPLES];
    let mut shapes = 0;
    for (step, sample) in measures.iter_mut().enumerate() {
        let start = Instant::now();
        let allocations = measure(|| frame(&mut tree, &mut text, step));
        *sample = (
            start.elapsed().as_micros(),
            allocations.bytes_total,
            allocations.count_total,
        );
        let (reshapes, overflowed) = text.drain_reshapes();
        assert!(!overflowed);
        shapes += reshapes.count();
    }
    measures.sort_unstable();
    let (median_us, _, _) = measures[SAMPLES / 2];
    let max_bytes = measures.iter().map(|sample| sample.1).max().unwrap();
    let max_allocations = measures.iter().map(|sample| sample.2).max().unwrap();
    println!(
        "{ROWS} eager rows, {SAMPLES} warmed resize frames (layout + draw extraction): {median_us} us median, {max_bytes} B / {max_allocations} allocations max, {shapes} Parley shapes"
    );
    assert_eq!(shapes, 0);
    // Flexbox still reserves its item and line arrays when the viewport changes.
    assert!(max_allocations <= 6, "{max_allocations} heap allocations");
    assert!(max_bytes <= 800_000, "{max_bytes} B of heap traffic");

    frame(&mut tree, &mut text, 0);
    let still = measure(|| frame(&mut tree, &mut text, 0));
    assert_eq!((still.bytes_total, still.count_total), (0, 0));

    for step in [0, STEPS / 4, STEPS / 2, STEPS, SAMPLES - STEPS / 2] {
        frame(&mut tree, &mut text, step);
        let (mut fresh, _) = eager_list();
        run_layout(
            &mut fresh,
            &mut text_cache(128 * 1024 * 1024),
            viewport(step),
        );
        for (cached, reference) in tree.node_ids().zip(fresh.node_ids()) {
            assert_eq!(
                tree.bounds(cached),
                fresh.bounds(reference),
                "step {step}, node {cached:?}"
            );
            assert_eq!(
                tree.layout_metrics(cached),
                fresh.layout_metrics(reference),
                "step {step}, node {cached:?}"
            );
        }
    }
}

#[test]
fn resizing_height_and_changing_vertical_align_reuse_draft_and_placeholder_shapes() {
    use fret_core::{ChangeSource, FocusMode, paint::extract_draw_list, text::TextVerticalAlign};

    let mut tree = UiTree::new();
    let field = tree.spawn(
        NodeKind::Text("".into()),
        NodeStyle::default().with(|style| {
            style.width = Length::Px(110.0);
            style.height = Length::Px(42.0);
            style.focus_mode = FocusMode::All;
        }),
    );
    tree.set_text_input(field, Some(Default::default()));
    tree.set_text_placeholder(field, Some("hint".into()));
    assert!(tree.set_focus_in(field, field));
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(font_test_data::AHEM);
    let mut list = DrawList::new();
    let mut paint = PaintCache::new();
    cache.track_reshapes(16);
    let mut frame = |tree: &mut UiTree, cache: &mut TextLayoutCache| {
        tree.layout(LayoutPass::new(ViewportMetrics::new([180.0, 180.0])).with_text(cache, 1.5));
        extract_draw_list(tree, field, cache, &mut paint, 1.5, &mut list);
        (
            list.glyphs()[0].y,
            tree.ime_query(field, cache).unwrap().cursor_area().y,
        )
    };
    let (glyph, caret) = frame(&mut tree, &mut cache);
    assert_eq!(cache.drain_reshapes().0.count(), 2);
    tree.node_mut(field)
        .unwrap()
        .edit_style(|style| style.height = Length::Px(74.0))
        .unwrap();
    let (next_glyph, next_caret) = frame(&mut tree, &mut cache);
    assert!((next_glyph - glyph - 16.0).abs() < 0.001);
    assert!((next_caret - caret - 16.0).abs() < 0.001);
    assert!(tree.set_text_vertical_align(field, Some(TextVerticalAlign::Bottom)));
    let (bottom, _) = frame(&mut tree, &mut cache);
    assert!(bottom > next_glyph);
    assert_eq!(cache.drain_reshapes().0.count(), 0);
    assert!(tree.paste_text(field, "AA AA", ChangeSource::Keyboard));
    frame(&mut tree, &mut cache);
    let _ = cache.drain_reshapes();
    tree.node_mut(field)
        .unwrap()
        .edit_style(|style| style.height = Length::Px(8.0))
        .unwrap();
    let (_, overflow_y) = frame(&mut tree, &mut cache);
    // The optical box can fit while the full-height caret is clipped to the control.
    assert_eq!(overflow_y, 0.0);
    assert_eq!(cache.drain_reshapes().0.count(), 0);
}

fn paragraphs() -> (UiTree, NodeId) {
    use fret_core::text::{TextDirection, TextOverflow, WordBreak};
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Percent(100.);
            s.height = Length::Percent(100.);
            s.flex_direction = FlexDirection::Column;
        }),
    );
    let ascii = "The office staff finished filing the official report. ";
    for (index, phrase) in [
        ascii,
        ascii,
        "布局引擎在调整窗口大小时重新计算换行。",
        "مرحبا بالعالم من مكتب المدينة ",
        "Please review this message before replying. ",
        "Abcdefghijklmnopqrstuvwxyz",
        "Family 👩‍👩‍👧‍👦 and friends 🎉 ",
    ]
    .into_iter()
    .enumerate()
    {
        let paragraph = phrase.repeat(6);
        assert!(paragraph.len() > 128);
        let id = tree
            .spawn_child(
                root,
                NodeKind::Text(paragraph.into()),
                NodeStyle::default().with(|s| {
                    s.width = Length::Percent(100.);
                    s.flex_shrink = 0.;
                }),
            )
            .unwrap();
        tree.node_mut(id)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|s| {
                s.font_size = Length::Px(15.);
                s.wrap = true;
                match index {
                    3 => s.direction = TextDirection::Rtl,
                    4 => {
                        s.max_lines = std::num::NonZeroU32::new(3);
                        s.text_overflow = TextOverflow::Ellipsis;
                    }
                    5 => s.word_break = WordBreak::BreakAll,
                    _ => {}
                }
            })))
            .unwrap();
    }
    (tree, root)
}

#[test]
fn wrapping_paragraphs_reuse_shapes_across_width_sweeps() {
    const BUDGET: usize = 8 * 1024 * 1024;
    let (mut tree, root) = paragraphs();
    let mut text = text_cache(BUDGET);
    // Warm only the measurement working set. Display entries would mask
    // evictions of offscreen shapes during the following width sweep.
    for width in [410., 175.] {
        run_layout(&mut tree, &mut text, [width, 5000.]);
    }
    let before = text.shape_count();
    for width in [176., 177., 178., 179., 320., 540., 160., 321.] {
        run_layout(&mut tree, &mut text, [width, 5000.]);
        let (mut fresh, _) = paragraphs();
        run_layout(&mut fresh, &mut text_cache(BUDGET), [width, 5000.]);
        for &id in tree.children(root) {
            assert_eq!(
                tree.layout_metrics(id),
                fresh.layout_metrics(id),
                "{id:?} at {width}"
            );
            assert_eq!(tree.local_bounds(id), fresh.local_bounds(id));
        }
    }
    assert_eq!(text.shape_count(), before);
    let mut paint = PaintCache::new();
    let mut list = DrawList::new();
    for width in [280., 281., 282., 283., 170., 460., 280.] {
        let before = text.shape_count();
        run_layout(&mut tree, &mut text, [width, 5000.]);
        extract_draw_list_unobserved(&tree, root, &mut text, &mut paint, 1., &mut list);
        assert!(!list.glyphs().is_empty());
        let (mut fresh, other) = paragraphs();
        let mut cold = text_cache(BUDGET);
        run_layout(&mut fresh, &mut cold, [width, 5000.]);
        let mut expected = DrawList::new();
        extract_draw_list_unobserved(
            &fresh,
            other,
            &mut cold,
            &mut PaintCache::new(),
            1.,
            &mut expected,
        );
        assert_eq!(list.glyphs(), expected.glyphs(), "width {width}");
        for &id in tree.children(root) {
            let lines = text.semantic_lines(&tree, id).collect::<Vec<_>>();
            assert!(lines.len() > 1);
            assert_eq!(lines, cold.semantic_lines(&fresh, id).collect::<Vec<_>>());
            assert_eq!(tree.layout_metrics(id), fresh.layout_metrics(id));
        }
        // Initial paint also shapes the ellipsis marker.
        if width != 280. {
            assert_eq!(text.shape_count(), before);
        }
    }
}
