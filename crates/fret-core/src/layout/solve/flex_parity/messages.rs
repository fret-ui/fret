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

fn messages(count: usize) -> (UiTree, Vec<Card>) {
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
    let cards = (0..count)
        .map(|n| {
            let row = tree
                .spawn_child(
                    root,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.w = Some(AxisSizing::Length(Length::Percent(100.)));
                        s.topology = Some(ContainerTopology::Row);
                        s.flex_shrink = 0.;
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
                .spawn_child(avatar, NodeKind::Text("AL".into()), NodeStyle::default())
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
                    NodeKind::Text("Avery Lee".into()),
                    NodeStyle::default(),
                )
                .unwrap();
            let time = tree
                .spawn_child(header, NodeKind::Text("12:45".into()), NodeStyle::default())
                .unwrap();
            let text = PHRASES[n % PHRASES.len()].repeat(1 + n % DISTINCT / PHRASES.len());
            let body = tree
                .spawn_child(
                    column,
                    NodeKind::Text(text.trim_end().into()),
                    NodeStyle::default().with(|s| {
                        s.w = Some(AxisSizing::Length(Length::Percent(100.)));
                    }),
                )
                .unwrap();
            tree.set_text_style(
                body,
                Some(TextStyle::default().with(|s| {
                    s.font_size = Length::Px(14.);
                    s.wrap = true;
                })),
            )
            .unwrap();
            [row, avatar, initials, column, header, author, time, body]
        })
        .collect();
    (tree, cards)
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

fn parity(tree: &UiTree, actual: &[Card], oracle: &UiTree, expected: &[Card], width: usize) {
    let baseline = |t: &UiTree, id| {
        t.layout
            .caches
            .entries
            .final_baseline(t.layout.nodes[id].cache_id)
    };
    // All twelve cards repeat in order. Accumulate their reference heights in
    // solver order, including the rounding of each individual addition.
    let mut y = 0.;
    for (index, (card, reference)) in actual.iter().zip(expected.iter().cycle()).enumerate() {
        for (&id, &other) in card.iter().zip(reference) {
            let a = tree.layout.nodes[id].measured;
            let mut b = oracle.layout.nodes[other].measured;
            if id == card[0] {
                b.order = index as u32;
                b.location.y = y;
                y += b.size.height;
            }
            assert_eq!(layout_bits(a), layout_bits(b), "{width} {id:?}");
            assert_eq!(a, b, "{width} {id:?}");
            assert_eq!(
                a.scrollable_overflow_rect.is_reversed(),
                b.scrollable_overflow_rect.is_reversed()
            );
            assert_eq!(
                baseline(tree, id),
                baseline(oracle, other),
                "{width} {id:?}"
            );
        }
    }
}

#[test]
fn message_cards_preserve_insets_alignment_and_header_constraints() {
    for direction in [Direction::Ltr, Direction::Rtl] {
        for variant in 0..5 {
            let build = || {
                let (mut tree, cards) = messages(DISTINCT);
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
                layout(&mut oracle, &mut cold, w, direction);
                parity(&tree, &cards, &oracle, &expected, w);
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

#[test]
fn message_cards_share_breaks_through_continuous_resize() {
    let (mut tree, cards) = messages(ROWS);
    let (mut oracle, expected) = messages(DISTINCT);
    oracle.layout.caches.reference_flex = true;
    let (mut text, mut cold) = (cache(8 << 20), cache(0));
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
    for w in (640..=1200).chain((640..1200).rev()) {
        let prior = TextLayoutCache::break_counts();
        let alloc = allocation_counter::measure(|| layout(&mut tree, &mut text, w, Direction::Ltr));
        let counts = TextLayoutCache::break_counts();
        let rows = tree.take_resized_rows();
        assert_eq!(
            rows,
            ROWS,
            "{w} {:?}",
            tree.layout.caches.rows.get(cards[0][0])
        );
        hits += rows;
        assert_eq!(
            std::mem::take(&mut tree.layout.caches.placed_columns),
            ROWS,
            "{w}"
        );
        assert_eq!(counts.0, warm.0);
        assert!(counts.1 - prior.1 <= DISTINCT, "{w} {counts:?} {prior:?}");
        assert_eq!(text.shape_count(), shapes, "{w}");
        assert_eq!((alloc.bytes_total, alloc.count_total), (0, 0), "{w}");
        layout(&mut oracle, &mut cold, w, Direction::Ltr);
        parity(&tree, &cards, &oracle, &expected, w);
    }
    println!(
        "{hits} row hits, {} extracts, {} warm measures",
        warm.0 - before.0,
        TextLayoutCache::break_counts().1 - warm.1
    );
}
