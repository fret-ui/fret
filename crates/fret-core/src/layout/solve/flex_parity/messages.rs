use super::*;
use crate::{
    NodeId,
    layout::{AxisSizing, ContainerTopology},
    text::TextStyle,
};

const ROWS: usize = 3000;
const PHRASES: [&str; 6] = [
    "The river path is open again after the rain. We can meet by the old bridge before lunch. ",
    "I left a copy of the revised schedule with the front desk for everyone arriving tomorrow. ",
    "We have a few more places in the workshop if anyone else would like to join us this week. ",
    "Please check the notes from our last meeting before the team gets together on Thursday. ",
    "The library has extended its opening hours. The reading room will stay open until sunset. ",
    "I added the photographs from our walk to the album and sent a link to the whole group. ",
];
const DISTINCT: usize = PHRASES.len() * 2;
type Card = [NodeId; 8];

fn message(index: usize) -> String {
    PHRASES[index % PHRASES.len()].repeat(1 + index / PHRASES.len())
}

fn attachment(index: usize) -> String {
    // Distinct filenames share word widths. This gives the large fixture a
    // small, reproducible set of breakpoints, including same-height moves.
    let tag = ["abc", "acb", "bac", "bca", "cab", "cba"][index % 6];
    let report = format!("quarterly_sales_and_inventory_reconciliation_report_{tag}.pdf");
    let summary = "regional_inventory_and_payment_processing_summary.pdf";
    if index < 6 {
        format!("The following report is ready for review: {report}")
    } else {
        format!("The following reports are ready for review: {report} and {summary}")
    }
}

type Body = fn(usize) -> String;

fn messages(count: usize, body_text: Body) -> (UiTree, Vec<Card>) {
    let (tree, _, cards) = build_messages(count, body_text, false);
    (tree, cards)
}

impl UiTree {
    pub(crate) fn message_dashboard(count: usize) -> (Self, NodeId, Vec<Card>) {
        build_messages(count, message, true)
    }
}

fn build_messages(count: usize, body_text: Body, dashboard: bool) -> (UiTree, NodeId, Vec<Card>) {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Percent(100.);
            s.height = Length::Percent(100.);
            s.flex_direction = FlexDirection::Column;
            s.overflow_y = Overflow::Scroll;
        }),
    );
    let list = if dashboard {
        tree.spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.topology = Some(ContainerTopology::Col);
                s.w = Some(AxisSizing::Length(Length::Percent(100.)));
                s.padding = EdgeInsets::all(Length::Px(24.));
                s.gap = Length::Px(12.);
            }),
        )
        .unwrap()
    } else {
        root
    };
    let label = || NodeStyle::default().with(|s| s.topology = Some(ContainerTopology::Frame));
    let cards = (0..count)
        .map(|n| {
            let row = tree
                .spawn_child(
                    list,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.w = Some(AxisSizing::Length(Length::Percent(100.)));
                        s.topology = Some(ContainerTopology::Row);
                        s.background = fret_render::Color::WHITE;
                        s.corners = fret_render::Corners::all(12.);
                        s.decoration = Some(fret_render::QuadDecoration::default().with(|d| {
                            d.shadows.push(fret_render::BoxShadow::new(
                                [0., 4.],
                                12.,
                                0.,
                                fret_render::Color::BLACK,
                                false,
                            ));
                        }));
                        s.padding = EdgeInsets::all(Length::Px(16.));
                        s.padding.start = Length::Px(20.);
                        s.padding.end = Length::Px(20.);
                        s.gap = Length::Px(12.);
                        s.align_items = AlignItems::START;
                    }),
                )
                .unwrap();
            let avatar = tree
                .spawn_child(
                    row,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.w = Some(AxisSizing::Length(Length::Px(36.)));
                        s.h = Some(AxisSizing::Length(Length::Px(36.)));
                        s.topology = Some(ContainerTopology::Row);
                        s.align_items = AlignItems::CENTER;
                        s.justify_content = JustifyContent::CENTER;
                    }),
                )
                .unwrap();
            let initials = tree
                .spawn_child(avatar, NodeKind::Text("AL".into()), label())
                .unwrap();
            let column = tree
                .spawn_child(
                    row,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.w = Some(AxisSizing::Fr(1.));
                        s.topology = Some(ContainerTopology::Col);
                    }),
                )
                .unwrap();
            let header = tree
                .spawn_child(
                    column,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.h = Some(AxisSizing::Length(Length::Px(20.)));
                        s.topology = Some(ContainerTopology::Row);
                        s.align_items = AlignItems::CENTER;
                        s.gap = Length::Px(8.);
                    }),
                )
                .unwrap();
            let author = tree
                .spawn_child(
                    header,
                    NodeKind::Text(["Avery Lee", "Morgan Diaz", "Kai Patel"][n % 3].into()),
                    label(),
                )
                .unwrap();
            let time = tree
                .spawn_child(
                    header,
                    NodeKind::Text(if n % 2 == 0 { "09:32" } else { "12:45" }.into()),
                    label(),
                )
                .unwrap();
            let text = body_text(n % DISTINCT);
            let body = tree
                .spawn_child(
                    column,
                    NodeKind::Text(text.trim_end().into()),
                    label().with(|s| {
                        s.w = Some(AxisSizing::Length(Length::Percent(100.)));
                    }),
                )
                .unwrap();
            tree.set_text_style(
                body,
                Some(TextStyle::default().with(|s| {
                    s.font_size = Length::Px(14.);
                    s.line_height = crate::text::LineHeight::FontSizeRelative(1.43);
                    s.wrap = true;
                })),
            )
            .unwrap();
            [row, avatar, initials, column, header, author, time, body]
        })
        .collect();
    (tree, root, cards)
}

fn cache(bytes: usize) -> TextLayoutCache {
    let mut text = TextLayoutCache::with_budget(bytes);
    text.register_font_bytes(ttf_noto_sans::REGULAR);
    text
}

fn layout(tree: &mut UiTree, text: &mut TextLayoutCache, width: usize, direction: Direction) {
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([width as f32, 800.]))
            .with_direction(direction)
            .with_text(text, 1.),
    );
    tree.clear_dirty();
}

fn cold_layout(
    tree: &mut UiTree,
    cards: &[Card],
    text: &mut TextLayoutCache,
    width: usize,
    direction: Direction,
) {
    let root = tree.layout.nodes[cards[0][0]].parent.unwrap();
    for id in std::iter::once(root).chain(cards.iter().flatten().copied()) {
        tree.layout.caches.clear(id, &mut tree.layout.nodes[id]);
    }
    layout(tree, text, width, direction);
}

type Geometry = (taffy::Layout, Option<u32>);

fn geometry(tree: &UiTree, id: NodeId) -> Geometry {
    let node = &tree.layout.nodes[id];
    (
        node.measured,
        tree.layout.caches.entries.final_baseline(node.cache_id),
    )
}

struct Reference {
    cards: Vec<[Geometry; 8]>,
    root: Geometry,
    limit: [f32; 2],
}

impl Reference {
    fn capture(tree: &UiTree, cards: &[Card]) -> Self {
        let root = tree.layout.nodes[cards[0][0]].parent.unwrap();
        Self {
            cards: cards
                .iter()
                .map(|card| card.map(|id| geometry(tree, id)))
                .collect(),
            root: geometry(tree, root),
            limit: tree.scroll_limit(root),
        }
    }

    fn check(&self, tree: &UiTree, actual: &[Card], width: usize) {
        let compare = |id, (expected, baseline): Geometry| {
            let (layout, line) = geometry(tree, id);
            assert_eq!(layout_bits(layout), layout_bits(expected), "{width} {id:?}");
            assert_eq!(layout.order, expected.order);
            assert_eq!(
                layout.scrollable_overflow_rect.is_reversed(),
                expected.scrollable_overflow_rect.is_reversed()
            );
            assert_eq!(line, baseline, "{width} {id:?}");
        };
        // Repeated cards accumulate fractional heights in solver order.
        let repeat = actual.len() != self.cards.len();
        let mut y = 0.;
        for (index, (card, expected)) in actual.iter().zip(self.cards.iter().cycle()).enumerate() {
            let mut row = expected[0];
            if repeat {
                row.0.order = index as u32;
                row.0.location.y = y;
            }
            compare(card[0], row);
            y += row.0.size.height;
            for (&id, &node) in card[1..].iter().zip(&expected[1..]) {
                compare(id, node);
            }
        }
        let root = tree.layout.nodes[actual[0][0]].parent.unwrap();
        let (mut layout, baseline) = self.root;
        let mut limit = self.limit;
        if repeat {
            let overflow = layout.scrollable_overflow_rect;
            let mut rect = overflow.rect();
            rect.bottom = y;
            layout.scrollable_overflow_rect =
                taffy::tree::ScrollableOverflow::new(rect, overflow.is_reversed());
            limit[1] = (y - layout.size.height).max(0.);
        }
        compare(root, (layout, baseline));
        assert_eq!(
            tree.layout.nodes[root]
                .measured
                .scrollable_overflow_rect
                .rect()
                .bottom,
            y
        );
        assert_eq!(
            tree.scroll_limit(root).map(f32::to_bits),
            limit.map(f32::to_bits)
        );
    }
}

#[test]
fn dashboard_paint_matches_cold_breaks_at_each_width() {
    use crate::paint::{PaintCache, extract_draw_list};
    let (mut tree, root, _) = UiTree::message_dashboard(DISTINCT);
    let (mut oracle, other, _) = UiTree::message_dashboard(DISTINCT);
    oracle.layout.caches.reference_flex = true;
    let (mut warm, mut cold) = (cache(8 << 20), cache(0));
    let mut paint = PaintCache::new();
    let mut actual = fret_render::DrawList::new();
    let mut expected = fret_render::DrawList::new();
    for width in (640..=1200).chain([1280, 1200, 900, 1280, 720, 640]) {
        layout(&mut tree, &mut warm, width, Direction::Ltr);
        layout(&mut oracle, &mut cold, width, Direction::Ltr);
        extract_draw_list(&tree, root, &mut warm, &mut paint, 1., &mut actual);
        extract_draw_list(
            &oracle,
            other,
            &mut cold,
            &mut PaintCache::new(),
            1.,
            &mut expected,
        );
        assert_eq!(actual.glyphs().len(), expected.glyphs().len(), "{width}");
        for (a, b) in actual.glyphs().iter().zip(expected.glyphs()) {
            assert_eq!(a, b, "{width}");
        }
    }
}

#[test]
fn dashboard_probes_and_geometry_match_cold_flex() {
    use super::super::horizontal::Column;
    assert_eq!(size_of::<Column>(), 48);
    for direction in [Direction::Ltr, Direction::Rtl] {
        let (mut tree, root, cards) = UiTree::message_dashboard(DISTINCT);
        let mut text = cache(8 << 20);
        for (step, width) in [1280, 1200, 900, 1280, 640, 204, 100, 1200, 1024, 900]
            .into_iter()
            .enumerate()
        {
            let (mut oracle, _, expected) = UiTree::message_dashboard(DISTINCT);
            oracle.layout.caches.reference_flex = true;
            if step >= 8 {
                for (target, ids) in [(&mut tree, &cards), (&mut oracle, &expected)] {
                    target.set_text(ids[0][5], "Longer author name").unwrap();
                    target
                        .node_mut(ids[1][4])
                        .unwrap()
                        .edit_style(|s| s.gap = Length::Percent(5.))
                        .unwrap();
                    target
                        .node_mut(ids[2][3])
                        .unwrap()
                        .edit_style(|s| s.gap = Length::Px(6e11))
                        .unwrap();
                }
            }
            layout(&mut tree, &mut text, width, direction);
            layout(&mut oracle, &mut cache(0), width, direction);
            for id in tree.node_ids() {
                let (actual, baseline) = geometry(&tree, id);
                let (cold, expected) = geometry(&oracle, id);
                assert_eq!(
                    layout_bits(actual),
                    layout_bits(cold),
                    "{direction:?} {width} {id:?}"
                );
                assert_eq!(actual, cold);
                assert_eq!(baseline, expected, "{direction:?} {width} {id:?}");
                assert_eq!(
                    tree.scroll_limit(id).map(f32::to_bits),
                    oracle.scroll_limit(id).map(f32::to_bits)
                );
            }
            assert!(tree.scroll_limit(root)[1] > 0.);
            if direction == Direction::Ltr && step == 0 {
                for card in &cards {
                    tree.watch_layout_probes(card[4]);
                    tree.watch_layout_probes(card[0]);
                }
            } else if direction == Direction::Ltr && step <= 4 {
                for card in &cards {
                    let probes = &tree.layout.caches.watched_probes;
                    assert_eq!(probes[&card[4]], 0, "header at {width}");
                    assert_eq!(probes[&card[0]], step, "only final placement at {width}");
                }
            }
        }
    }
}

#[test]
fn message_cards_preserve_insets_alignment_and_header_constraints() {
    for direction in [Direction::Ltr, Direction::Rtl] {
        for variant in 0..5 {
            let build = || {
                let (mut tree, cards) = messages(DISTINCT, message);
                for &[_, _, _, column, header, _, _, body] in &cards {
                    tree.node_mut(column)
                        .unwrap()
                        .edit_style(|s| {
                            s.gap = Length::Px(1.25);
                            if variant == 1 {
                                s.padding = EdgeInsets::all(Length::Px(3.5));
                                s.border_width = 1.;
                            }
                        })
                        .unwrap();
                    tree.node_mut(body)
                        .unwrap()
                        .edit_style(|s| {
                            s.align_self = Some(AlignItems::END);
                            if variant == 2 {
                                s.padding = EdgeInsets::all(Length::Px(2.5));
                                s.border_width = 1.;
                            }
                            if variant == 3 {
                                s.margin.start = Length::Px(2.);
                            }
                        })
                        .unwrap();
                    if variant == 4 {
                        tree.node_mut(header)
                            .unwrap()
                            .edit_style(|s| s.max_width = Length::Px(134.))
                            .unwrap();
                    }
                }
                (tree, cards)
            };
            let (mut tree, cards) = build();
            let (mut oracle, expected) = build();
            oracle.layout.caches.reference_flex = true;
            let (mut text, mut cold) = (cache(8 << 20), cache(0));
            for (index, w) in [640, 178, 190, 800, 209].into_iter().enumerate() {
                layout(&mut tree, &mut text, w, direction);
                cold_layout(&mut oracle, &expected, &mut cold, w, direction);
                Reference::capture(&oracle, &expected).check(&tree, &cards, w);
                let hits = tree.take_resized_rows();
                let placed = std::mem::take(&mut tree.layout.caches.placed_columns);
                assert_eq!(
                    hits,
                    if index == 0 || variant == 3 {
                        0
                    } else {
                        DISTINCT
                    }
                );
                assert_eq!(placed, if variant == 0 { hits } else { 0 });
            }
        }
    }
}

fn sweep(
    count: usize,
    body: Body,
    widths: &[usize],
    mut check: impl FnMut(&UiTree, &[Card], usize, usize),
) {
    let (mut tree, cards) = messages(count, body);
    let mut text = cache(8 << 20);
    let before = TextLayoutCache::break_counts();
    for w in 630..640 {
        layout(&mut tree, &mut text, w, Direction::Ltr);
    }
    tree.take_resized_rows();
    tree.layout.caches.placed_columns = 0;
    let shapes = text.shape_count();
    let warm = TextLayoutCache::break_counts();
    assert_eq!(warm.0 - before.0, DISTINCT);
    for card in &cards[..DISTINCT] {
        assert!(text.has_break_units((tree.id(), card[7])));
    }
    let mut hits = 0;
    for (index, &w) in widths.iter().enumerate() {
        let prior = TextLayoutCache::break_counts();
        let alloc = allocation_counter::measure(|| layout(&mut tree, &mut text, w, Direction::Ltr));
        let counts = TextLayoutCache::break_counts();
        let rows = tree.take_resized_rows();
        assert_eq!(
            rows,
            count,
            "{w} {:?}",
            tree.layout.caches.rows.get(cards[0][0])
        );
        hits += rows;
        assert_eq!(
            std::mem::take(&mut tree.layout.caches.placed_columns),
            count,
            "{w}"
        );
        assert_eq!(counts.0, warm.0);
        assert!(counts.1 - prior.1 <= DISTINCT, "{w} {counts:?} {prior:?}");
        assert_eq!(text.shape_count(), shapes, "{w}");
        assert_eq!((alloc.bytes_total, alloc.count_total), (0, 0), "{w}");
        check(&tree, &cards, index, w);
    }
    println!(
        "{hits} row hits, {} extracts, {} warm measures",
        warm.0 - before.0,
        TextLayoutCache::break_counts().1 - warm.1
    );
}

#[test]
fn message_cards_share_breaks_through_continuous_resize() {
    let widths: Vec<_> = (640..=1200).chain((640..1200).rev()).collect();
    // The retained tree sees one uninterrupted sweep. Only the independent
    // cold solves run concurrently, with bounded lookahead per worker.
    std::thread::scope(|scope| {
        const WORKERS: usize = 5;
        let results = std::array::from_fn::<_, WORKERS, _>(|offset| {
            let (send, recv) = std::sync::mpsc::sync_channel(2);
            let steps = widths.iter().skip(offset).step_by(WORKERS);
            scope.spawn(move || {
                let (mut tree, cards) = messages(DISTINCT, message);
                tree.layout.caches.reference_flex = true;
                let mut cold = cache(0);
                for &w in steps {
                    cold_layout(&mut tree, &cards, &mut cold, w, Direction::Ltr);
                    if send.send(Reference::capture(&tree, &cards)).is_err() {
                        return;
                    }
                }
            });
            recv
        });
        sweep(2 * DISTINCT, message, &widths, |tree, cards, index, w| {
            results[index % WORKERS]
                .recv()
                .unwrap()
                .check(tree, cards, w);
        });
    });
}

#[test]
fn message_cards_at_scale_cross_every_line_break() {
    let (mut oracle, expected) = messages(DISTINCT, attachment);
    let mut text = cache(8 << 20);
    let mut prior = vec![Vec::new(); DISTINCT];
    let mut widths = std::collections::BTreeSet::from([640, 1200]);
    widths.extend((640..1200).step_by(140));
    let mut transitions = [0usize; DISTINCT];
    for w in 640..=1200 {
        layout(&mut oracle, &mut text, w, Direction::Ltr);
        for ((card, ranges), changes) in expected.iter().zip(&mut prior).zip(&mut transitions) {
            let next: Vec<_> = text
                .semantic_lines(&oracle, card[7])
                .map(|(range, _)| range)
                .collect();
            assert!(!next.is_empty());
            if w > 640 && next != *ranges {
                *changes += 1;
                widths.extend([w - 1, w, (w + 1).min(1200)]);
            }
            *ranges = next;
        }
    }
    assert!(transitions.iter().all(|&n| n > 0), "{transitions:?}");
    let widths: Vec<_> = widths
        .iter()
        .chain(widths.iter().rev().skip(1))
        .copied()
        .collect();
    println!("{transitions:?} line transitions, {} frames", widths.len());
    std::thread::scope(|scope| {
        let mut full = [640, 1200].map(|width| {
            Some(scope.spawn(move || {
                let (mut tree, cards) = messages(ROWS, attachment);
                tree.layout.caches.reference_flex = true;
                layout(&mut tree, &mut cache(0), width, Direction::Ltr);
                Reference::capture(&tree, &cards)
            }))
        });
        let (mut tree, ids) = messages(DISTINCT, attachment);
        tree.layout.caches.reference_flex = true;
        let mut cold = cache(0);
        sweep(ROWS, attachment, &widths, |actual, cards, index, w| {
            cold_layout(&mut tree, &ids, &mut cold, w, Direction::Ltr);
            Reference::capture(&tree, &ids).check(actual, cards, w);
            if w == 1200 || index + 1 == widths.len() {
                full[usize::from(w == 1200)]
                    .take()
                    .unwrap()
                    .join()
                    .unwrap()
                    .check(actual, cards, w);
            }
        });
    });
}
