use std::mem::size_of;
use std::sync::Arc;

use allocation_counter::measure;
use fret_core::behaviors::{
    Layer, LayerKind, OpenPresentation, PanelPresence, PortalClip, PortalModal,
};
use fret_core::layout::{
    Direction, Display, EdgeInsets, Edges, LayoutDirection, LayoutPass, Length, Overflow, Position,
    Size, ViewportMetrics,
};
use fret_core::paint::{ConcentricFrame, PaintCache, extract_draw_list};
use fret_core::runtime::{
    InkSlotId, LayoutNodeFlags as Flags, MetricField, NodeTypographySlots, TextMetrics,
    ThemeContextId, ThemeMetricValue, ThemeScopeDiff, TokenSchemaId, TokenSlotId,
};
use fret_core::semantics::{SemanticsFlags, SemanticsNode};
use fret_core::text::{ResolvedTextStyle, TextLayoutCache};
use fret_core::{
    ActionId, CornerRadiusMode, DirtyFlags, EventKind, FocusMode, HitMode, NodeId, NodeKind,
    NodeStyle, PseudoState, SeatId, TextColorSpec, UiTree, UiValue,
};
use fret_render::{
    BorderWidths, ClipShape, Color, Corners, DrawCmd, DrawList, Icon, IconPath, IconStyle,
    PaintInkRef, QuadDecoration, QuadPaint, Rect, TextureId, UvRect,
};

const WHITE: Color = Color::from_linear(1.0, 1.0, 1.0, 1.0);
const DARK_INK: Color = Color::from_linear(0.05, 0.05, 0.05, 1.0);
const BASELINE_INK: Color = Color::from_linear(0.1, 0.2, 0.3, 1.0);
const ACCENT_INK: Color = Color::from_linear(0.1, 0.45, 0.85, 1.0);

fn sample_icon() -> NodeKind {
    NodeKind::Icon(Icon::new([IconPath::new(
        "M0 0 H24 V24 H0 Z",
        IconStyle::Fill,
    )]))
}

fn sample_sprite() -> NodeKind {
    NodeKind::Sprite {
        texture: TextureId(1),
        uv: UvRect::FULL,
        nine_slice: None,
    }
}

fn fixed_box(w: f32, h: f32) -> NodeStyle {
    NodeStyle::default().with(|style| {
        style.width = Length::Px(w);
        style.height = Length::Px(h);
        style.background = WHITE;
    })
}

fn quad_corners(list: &DrawList) -> Vec<Corners> {
    list.commands()
        .iter()
        .filter_map(|cmd| match cmd {
            DrawCmd::SdfQuad { paint, .. } => Some(
                paint
                    .and_then(|id| list.quad_paint(id))
                    .map_or(Corners::default(), |paint| paint.corners),
            ),
            _ => None,
        })
        .collect()
}

// ============================================================================
// ABI & Struct Size Invariants
// ============================================================================

#[test]
fn wave5a_struct_sizes_and_pseudo_bit_positions_hold() {
    assert_eq!(size_of::<PseudoState>(), 4);
    assert_eq!(size_of::<ConcentricFrame>(), 16);
    assert_eq!(size_of::<NodeTypographySlots>(), 8);
    assert_eq!(size_of::<QuadPaint>(), 40);
    assert!(size_of::<DrawCmd>() <= 64);

    // Existing bits 0..=21 remain untouched; item_group boundary bits occupy 22..=23.
    assert_eq!(PseudoState::HOVERED.bits(), 1 << 0);
    assert_eq!(PseudoState::RESIZING.bits(), 1 << 21);
    assert_eq!(PseudoState::FIRST_ITEM.bits(), 1 << 22);
    assert_eq!(PseudoState::LAST_ITEM.bits(), 1 << 23);
    assert_eq!(HitMode::default(), HitMode::Solid);
    assert_eq!(CornerRadiusMode::default(), CornerRadiusMode::Explicit);
    assert_eq!(TextColorSpec::default(), TextColorSpec::Inherit);
}

// ============================================================================
// Deliverable 1: u32 PseudoState + Pure @item_group Boundary States
// ============================================================================

#[test]
fn item_group_is_opt_in_and_tracks_single_insert_remove_reorder_and_hide() {
    let mut tree = UiTree::new();
    let plain = tree.spawn(NodeKind::Box, NodeStyle::default());
    let plain_child = tree
        .spawn_child(plain, NodeKind::Box, NodeStyle::default())
        .unwrap();
    assert!(!tree.is_item_group(plain));
    assert!(
        !tree
            .pseudo_state(plain_child)
            .intersects(PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM)
    );

    let group = tree.spawn(NodeKind::Box, NodeStyle::default());
    assert!(tree.set_item_group(group, true));
    assert!(!tree.set_item_group(group, true));
    assert!(tree.is_item_group(group));
    assert_eq!(tree.item_group_bounds(group), None);

    // Single visible child gets BOTH FIRST_ITEM and LAST_ITEM.
    let a = tree
        .spawn_child(group, NodeKind::Box, NodeStyle::default())
        .unwrap();
    assert_eq!(tree.item_group_bounds(group), Some((a, a)));
    assert_eq!(
        tree.pseudo_state(a) & (PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM),
        PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM
    );

    // Appending b and c shifts LAST_ITEM cleanly with zero margin/z-index mutation.
    let b = tree
        .spawn_child(group, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let c = tree
        .spawn_child(group, NodeKind::Box, NodeStyle::default())
        .unwrap();
    assert_eq!(tree.item_group_bounds(group), Some((a, c)));
    assert_eq!(
        tree.pseudo_state(a) & (PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM),
        PseudoState::FIRST_ITEM
    );
    assert_eq!(
        tree.pseudo_state(b) & (PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM),
        PseudoState::empty()
    );
    assert_eq!(
        tree.pseudo_state(c) & (PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM),
        PseudoState::LAST_ITEM
    );
    for node in [a, b, c] {
        let style = tree.style(node).unwrap();
        assert_eq!(style.margin, EdgeInsets::ZERO);
        assert_eq!(style.z_index, 0);
    }

    // Reorder [c, a, b]: c becomes FIRST_ITEM, b becomes LAST_ITEM, a clears both.
    tree.reorder_children(group, &[c, a, b]).unwrap();
    assert_eq!(tree.item_group_bounds(group), Some((c, b)));
    assert_eq!(
        tree.pseudo_state(c) & (PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM),
        PseudoState::FIRST_ITEM
    );
    assert_eq!(
        tree.pseudo_state(a) & (PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM),
        PseudoState::empty()
    );
    assert_eq!(
        tree.pseudo_state(b) & (PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM),
        PseudoState::LAST_ITEM
    );

    // Hide first item (c -> Display::None): a becomes FIRST_ITEM.
    assert!(
        tree.node_mut(c)
            .unwrap()
            .apply_property("display", &UiValue::from("none"))
    );
    assert_eq!(tree.item_group_bounds(group), Some((a, b)));
    assert!(
        !tree
            .pseudo_state(c)
            .intersects(PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM)
    );
    assert!(tree.pseudo_state(a).contains(PseudoState::FIRST_ITEM));

    // Hide last item (b -> Display::None): a is sole visible item -> FIRST_ITEM | LAST_ITEM.
    assert!(
        tree.node_mut(b)
            .unwrap()
            .apply_property("display", &UiValue::from("none"))
    );
    assert_eq!(tree.item_group_bounds(group), Some((a, a)));
    assert_eq!(
        tree.pseudo_state(a) & (PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM),
        PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM
    );

    // Reveal c -> c reclaims FIRST_ITEM, a keeps LAST_ITEM.
    assert!(
        tree.node_mut(c)
            .unwrap()
            .apply_property("display", &UiValue::from("flex"))
    );
    assert_eq!(tree.item_group_bounds(group), Some((c, a)));
    assert_eq!(
        tree.pseudo_state(c) & (PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM),
        PseudoState::FIRST_ITEM
    );
    assert_eq!(
        tree.pseudo_state(a) & (PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM),
        PseudoState::LAST_ITEM
    );

    // Remove c -> a becomes FIRST_ITEM | LAST_ITEM.
    assert!(tree.remove_subtree(c));
    assert_eq!(tree.item_group_bounds(group), Some((a, a)));
    assert_eq!(
        tree.pseudo_state(a) & (PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM),
        PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM
    );

    // Disabling item_group clears boundary bits cleanly.
    assert!(tree.set_item_group(group, false));
    assert!(!tree.is_item_group(group));
    assert!(
        !tree
            .pseudo_state(a)
            .intersects(PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM)
    );
}

#[test]
fn item_group_skips_exiting_out_of_flow_portal_hidden_and_traverses_contents() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, fixed_box(200.0, 100.0));
    let group = tree
        .spawn_child(surface, NodeKind::Box, NodeStyle::default())
        .unwrap();
    assert!(tree.set_item_group(group, true));

    // Leading out-of-flow absolute child is skipped.
    let abs = tree
        .spawn_child(
            group,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.position = Position::Absolute),
        )
        .unwrap();
    // Display::Contents wrapper exposes its flow children transparently.
    let wrapper = tree
        .spawn_child(
            group,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.display = Display::Contents),
        )
        .unwrap();
    let first = tree
        .spawn_child(wrapper, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let mid = tree
        .spawn_child(group, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let last = tree
        .spawn_child(group, NodeKind::Box, NodeStyle::default())
        .unwrap();
    // Trailing portal child is skipped once opened as a portal.
    let portal = tree
        .spawn_child(group, NodeKind::Box, fixed_box(40.0, 20.0))
        .unwrap();

    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 100.0])));
    let host = tree
        .capture_portal_host(surface, surface, PortalClip::Surface, PortalModal::Local)
        .unwrap();
    let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
    tree.open_presentation(OpenPresentation::portal_overlay(
        host,
        Layer::new(portal, LayerKind::Persistent),
        seat,
    ))
    .unwrap();

    assert_eq!(tree.item_group_bounds(group), Some((first, last)));
    assert!(
        !tree
            .pseudo_state(abs)
            .intersects(PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM)
    );
    assert!(
        !tree
            .pseudo_state(portal)
            .intersects(PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM)
    );
    assert!(tree.pseudo_state(first).contains(PseudoState::FIRST_ITEM));
    assert!(tree.pseudo_state(last).contains(PseudoState::LAST_ITEM));

    // Beginning an exit snapshot on `first` advances FIRST_ITEM to `mid`; cancelling restores it.
    assert!(tree.reserve_exit_snapshots(2));
    let exit_ticket = tree.begin_exit_snapshot(first, 1).unwrap();
    assert_eq!(tree.item_group_bounds(group), Some((mid, last)));
    assert!(!tree.pseudo_state(first).contains(PseudoState::FIRST_ITEM));
    assert!(tree.pseudo_state(mid).contains(PseudoState::FIRST_ITEM));

    assert!(tree.cancel_exit_snapshot(exit_ticket));
    assert_eq!(tree.item_group_bounds(group), Some((first, last)));
    assert!(tree.pseudo_state(first).contains(PseudoState::FIRST_ITEM));

    // Explicit exit completion reclaims `first` and hands FIRST_ITEM to `mid`.
    let exit_ticket = tree.begin_exit_snapshot(first, 1).unwrap();
    assert!(tree.set_exit_snapshot_remaining_tracks(exit_ticket, 0));
    tree.begin_frame();
    assert!(tree.kind(first).is_none());
    assert_eq!(tree.item_group_bounds(group), Some((mid, last)));

    // Parking `last` (in-flow hidden) or marking SemanticsFlags::HIDDEN skips it.
    let owner = tree.occupant_id(last).unwrap();
    let _ = tree.set_panel_presence(
        owner,
        PanelPresence::Park {
            reserve_layout: true,
        },
    );
    assert_eq!(tree.item_group_bounds(group), Some((mid, mid)));
    let _ = tree.set_panel_presence(owner, PanelPresence::InFlowReveal);
    assert_eq!(tree.item_group_bounds(group), Some((mid, last)));

    tree.node_mut(last)
        .unwrap()
        .set_semantics(Some(
            SemanticsNode::default().with(|n| n.flags = SemanticsFlags::HIDDEN),
        ))
        .unwrap();
    assert_eq!(tree.item_group_bounds(group), Some((mid, mid)));
    tree.node_mut(last).unwrap().set_semantics(None).unwrap();
    assert_eq!(tree.item_group_bounds(group), Some((mid, last)));

    // Converting `abs` from Absolute to Relative makes it the new FIRST_ITEM.
    tree.node_mut(abs)
        .unwrap()
        .edit_style(|s| s.position = Position::Relative)
        .unwrap();
    assert_eq!(tree.item_group_bounds(group), Some((abs, last)));
}

#[test]
fn item_group_preserves_logical_order_in_ltr_and_rtl_and_updates_without_allocs() {
    let mut tree = UiTree::new();
    let group = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| s.direction = LayoutDirection::Ltr),
    );
    assert!(tree.set_item_group(group, true));
    let items: Vec<NodeId> = (0..64)
        .map(|_| {
            tree.spawn_child(group, NodeKind::Box, fixed_box(16.0, 16.0))
                .unwrap()
        })
        .collect();
    let first = items[0];
    let middle = items[32];
    let last = items[63];

    // Switch to RTL: logical FIRST_ITEM and LAST_ITEM stay on items[0] and items[63].
    tree.node_mut(group)
        .unwrap()
        .edit_style(|s| s.direction = LayoutDirection::Rtl)
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([1200.0, 100.0])));
    assert_eq!(tree.item_group_bounds(group), Some((first, last)));
    assert!(tree.pseudo_state(first).contains(PseudoState::FIRST_ITEM));
    assert!(tree.pseudo_state(last).contains(PseudoState::LAST_ITEM));
    // Visually in RTL, logical first item is placed to the right of logical last item.
    assert!(tree.bounds(first).unwrap().x > tree.bounds(last).unwrap().x);

    // Warm up pseudo dirty set and verify steady-state O(1) visibility toggle allocates 0 B.
    let none = UiValue::from("none");
    let flex = UiValue::from("flex");
    let toggle = |tree: &mut UiTree, hidden| {
        let val = if hidden { &none } else { &flex };
        assert!(
            tree.node_mut(middle)
                .unwrap()
                .apply_property("display", val)
        );
        assert!(tree.node_mut(first).unwrap().apply_property("display", val));
        tree.clear_dirty();
        let _ = tree.drain_pseudo_dirty(|_| true).count();
    };
    toggle(&mut tree, true);
    toggle(&mut tree, false);
    let allocs = measure(|| {
        for _ in 0..16 {
            toggle(&mut tree, true);
            assert_eq!(tree.item_group_bounds(group), Some((items[1], last)));
            toggle(&mut tree, false);
            assert_eq!(tree.item_group_bounds(group), Some((first, last)));
        }
    });
    assert_eq!(allocs.bytes_total, 0, "{allocs:?}");
    assert_eq!(allocs.count_total, 0, "{allocs:?}");
}

// ============================================================================
// Deliverable 2: Paint-Domain .concentric / .parent_radius (16 B Stack Frame)
//                + Logical Edge-Pair Radii
// ============================================================================

#[test]
fn logical_edge_pair_radii_resolve_cleanly_in_ltr_and_rtl() {
    let mut style = NodeStyle::default();
    style.set_radius_start(Some(12.0));
    style.set_radius_end(Some(4.0));
    assert_eq!(
        style.resolve_corners(Direction::Ltr),
        Corners {
            top_left: 12.0,
            top_right: 4.0,
            bottom_right: 4.0,
            bottom_left: 12.0,
        }
    );
    assert_eq!(
        style.resolve_corners(Direction::Rtl),
        Corners {
            top_left: 4.0,
            top_right: 12.0,
            bottom_right: 12.0,
            bottom_left: 4.0,
        }
    );

    let mut vertical = NodeStyle::default();
    vertical.set_radius_top(Some(10.0));
    vertical.set_radius_bottom(Some(2.0));
    for dir in [Direction::Ltr, Direction::Rtl] {
        assert_eq!(
            vertical.resolve_corners(dir),
            Corners {
                top_left: 10.0,
                top_right: 10.0,
                bottom_right: 2.0,
                bottom_left: 2.0,
            }
        );
    }

    // Property-based radius-top / radius-bottom / radius-start / radius-end parity.
    let mut tree = UiTree::new();
    let node = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| s.direction = LayoutDirection::Rtl),
    );
    assert!(
        tree.node_mut(node)
            .unwrap()
            .apply_property("radius-top", &UiValue::F64(8.0))
    );
    assert!(
        tree.node_mut(node)
            .unwrap()
            .apply_property("radius-start", &UiValue::F64(14.0))
    );
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 100.0])));
    assert_eq!(
        tree.resolved_corners(node),
        Corners {
            top_left: 8.0,
            top_right: 14.0,
            bottom_right: 14.0,
            bottom_left: 0.0,
        }
    );
}

#[test]
fn concentric_frame_handles_asymmetric_padding_clamping_and_3_level_nesting_with_zero_allocs() {
    // Direct ConcentricFrame math: pad_x = 16dp, pad_y = 4dp -> min(16, 4) = 4.
    let frame = ConcentricFrame::from_corners(Corners::all(12.0));
    assert_eq!(
        frame.concentric(
            BorderWidths::default(),
            Edges {
                left: 16.0,
                right: 16.0,
                top: 4.0,
                bottom: 4.0,
            },
        ),
        Corners::all(8.0)
    );
    // Clamps to 0.0 when inset exceeds parent corner.
    assert_eq!(
        ConcentricFrame::from_corners(Corners::all(3.0)).concentric(
            BorderWidths([2.0; 4]),
            Edges {
                left: 5.0,
                right: 5.0,
                top: 5.0,
                bottom: 5.0,
            },
        ),
        Corners::default()
    );

    // 3-level nested concentric + sibling parent_radius + Display::Contents passthrough.
    let mut tree = UiTree::new();
    let l1 = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(120.0);
            s.height = Length::Px(120.0);
            s.background = WHITE;
            s.corners = Corners::all(20.0);
            s.padding = EdgeInsets {
                start: Length::Px(16.0),
                end: Length::Px(16.0),
                top: Length::Px(4.0),
                bottom: Length::Px(4.0),
                ..EdgeInsets::ZERO
            };
        }),
    );
    let contents_wrap = tree
        .spawn_child(
            l1,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.display = Display::Contents),
        )
        .unwrap();
    // L2 inside L1: parent r=20, min(0+16, 0+4) = 4 -> resolved r=16.
    // L2 itself has border=1, pad=3 on all sides -> inset = 4 for its children.
    let l2 = tree
        .spawn_child(
            contents_wrap,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(80.0);
                s.height = Length::Px(80.0);
                s.background = DARK_INK;
                s.corner_radius_mode = CornerRadiusMode::Concentric;
                s.border_width = 1.0;
                s.border_color = ACCENT_INK;
                s.padding = EdgeInsets::all(Length::Px(3.0));
                s.overflow_x = Overflow::Clip;
                s.overflow_y = Overflow::Clip;
                s.decoration = Some(QuadDecoration::default().with(|d| {
                    d.ring_width = 2.0;
                    d.ring_color = ACCENT_INK;
                }));
            }),
        )
        .unwrap();
    // L3a (.concentric inside L2): 16 - min(1+3, 1+3) = 12.
    let l3_concentric = tree
        .spawn_child(
            l2,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(30.0);
                s.height = Length::Px(30.0);
                s.background = WHITE;
                s.corner_radius_mode = CornerRadiusMode::Concentric;
            }),
        )
        .unwrap();
    // L3b (.parent_radius inside L2): copies L2's resolved 16 verbatim.
    let l3_parent = tree
        .spawn_child(
            l2,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(30.0);
                s.height = Length::Px(30.0);
                s.background = ACCENT_INK;
                s.corner_radius_mode = CornerRadiusMode::ParentRadius;
            }),
        )
        .unwrap();

    let viewport = ViewportMetrics::new([200.0, 200.0]);
    tree.layout(LayoutPass::new(viewport));
    let l2_bounds_concentric = tree.bounds(l2).unwrap();
    let l3_bounds_concentric = tree.bounds(l3_concentric).unwrap();

    // Verify resolved corners on tree API.
    assert_eq!(tree.resolved_corners(l1), Corners::all(20.0));
    assert_eq!(tree.resolved_corners(l2), Corners::all(16.0));
    assert_eq!(tree.resolved_corners(l3_concentric), Corners::all(12.0));
    assert_eq!(tree.resolved_corners(l3_parent), Corners::all(16.0));

    // Inherit corner_smoothing along .concentric / .parent_radius chains, with explicit 0.0 opt-out.
    tree.node_mut(l1)
        .unwrap()
        .edit_style(|s| s.corner_smoothing = Some(0.6))
        .unwrap();
    let l3_opt_out = tree
        .spawn_child(
            l2,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(12.0);
                s.height = Length::Px(12.0);
                s.background = WHITE;
                s.corner_radius_mode = CornerRadiusMode::Concentric;
                s.corner_smoothing = Some(0.0);
            }),
        )
        .unwrap();
    let l3_explicit = tree
        .spawn_child(
            l2,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(12.0);
                s.height = Length::Px(12.0);
                s.corners = Corners::all(6.0);
            }),
        )
        .unwrap();
    tree.layout(LayoutPass::new(viewport));
    assert_eq!(tree.resolved_corner_smoothing(l1), 0.6);
    assert_eq!(tree.resolved_corner_smoothing(l2), 0.6);
    assert_eq!(tree.resolved_corner_smoothing(l3_concentric), 0.6);
    assert_eq!(tree.resolved_corner_smoothing(l3_parent), 0.6);
    assert_eq!(tree.resolved_corner_smoothing(l3_opt_out), 0.0);
    assert_eq!(tree.resolved_corner_smoothing(l3_explicit), 0.0);
    // Clean up extra verification children so downstream assertions on L1..L3b stay identical.
    assert!(tree.remove_subtree(l3_opt_out));
    assert!(tree.remove_subtree(l3_explicit));
    tree.node_mut(l1)
        .unwrap()
        .edit_style(|s| s.corner_smoothing = None)
        .unwrap();
    tree.layout(LayoutPass::new(viewport));

    let mut text = TextLayoutCache::new();
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();
    extract_draw_list(&tree, l1, &mut text, &mut cache, 1.0, &mut list);

    // SdfQuad corners for L1, L2, L3a, L3b.
    assert_eq!(
        quad_corners(&list),
        vec![
            Corners::all(20.0),
            Corners::all(16.0),
            Corners::all(12.0),
            Corners::all(16.0),
        ]
    );

    // ClipBox pushed for L2 (overflow: clip, border=1, resolved concentric radius=16)
    // carries outer corners == 16.0 and resolves to padding-box inner radii == 15.0!
    let clip_info: Vec<(Corners, [f32; 4])> = list
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            DrawCmd::PushClip(ClipShape::Box(clip)) => {
                Some((clip.corners, clip.resolve(None).radii))
            }
            _ => None,
        })
        .collect();
    assert_eq!(clip_info, vec![(Corners::all(16.0), [15.0; 4])]);

    // Focus ring on L2 shares the same QuadPaint with corners == 16.0.
    let l2_quad_paint = list
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            DrawCmd::SdfQuad {
                paint: Some(id), ..
            } => list.quad_paint(*id),
            _ => None,
        })
        .find(|paint| paint.decoration.is_some())
        .expect("L2 quad carries focus ring decoration");
    assert_eq!(l2_quad_paint.corners, Corners::all(16.0));
    let deco = list.decoration(l2_quad_paint.decoration.unwrap()).unwrap();
    assert_eq!(deco.ring_width, 2.0);
    assert_eq!(deco.ring_color, ACCENT_INK);

    // Warm paint and verify 0 B steady-state paint allocations!
    extract_draw_list(&tree, l1, &mut text, &mut cache, 1.0, &mut list);
    let allocs = measure(|| {
        for _ in 0..10 {
            extract_draw_list(&tree, l1, &mut text, &mut cache, 1.0, &mut list);
        }
    });
    assert_eq!(allocs.bytes_total, 0, "{allocs:?}");
    assert_eq!(allocs.count_total, 0, "{allocs:?}");

    // Verify Taffy layout stays 100% untouched vs Explicit mode!
    tree.node_mut(l2)
        .unwrap()
        .set_corner_radius_mode(CornerRadiusMode::Explicit)
        .unwrap();
    tree.node_mut(l3_concentric)
        .unwrap()
        .set_corner_radius_mode(CornerRadiusMode::Explicit)
        .unwrap();
    tree.layout(LayoutPass::new(viewport));
    assert_eq!(tree.bounds(l2).unwrap(), l2_bounds_concentric);
    assert_eq!(tree.bounds(l3_concentric).unwrap(), l3_bounds_concentric);
}

#[test]
fn concentric_mirrors_directionally_between_ltr_and_rtl() {
    let mut tree = UiTree::new();
    let parent = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(100.0);
            s.height = Length::Px(100.0);
            s.background = WHITE;
            s.set_radius_start(Some(16.0));
            s.set_radius_end(Some(4.0));
            s.padding = EdgeInsets {
                start: Length::Px(6.0),
                end: Length::Px(2.0),
                top: Length::Px(10.0),
                bottom: Length::Px(10.0),
                ..EdgeInsets::ZERO
            };
        }),
    );
    let child = tree
        .spawn_child(
            parent,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(50.0);
                s.height = Length::Px(50.0);
                s.background = DARK_INK;
                s.corner_radius_mode = CornerRadiusMode::Concentric;
            }),
        )
        .unwrap();

    let mut text = TextLayoutCache::new();
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();

    // LTR: left=start(6), right=end(2), top=10, bottom=10 -> tl=16-6=10, tr=4-2=2, br=2, bl=10.
    tree.node_mut(parent)
        .unwrap()
        .edit_style(|s| s.direction = LayoutDirection::Ltr)
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 120.0])));
    extract_draw_list(&tree, parent, &mut text, &mut cache, 1.0, &mut list);
    let expected_ltr = Corners {
        top_left: 10.0,
        top_right: 2.0,
        bottom_right: 2.0,
        bottom_left: 10.0,
    };
    assert_eq!(tree.resolved_corners(child), expected_ltr);
    assert_eq!(quad_corners(&list)[1], expected_ltr);

    // RTL: left=end(2), right=start(6), top=10, bottom=10 -> tl=4-2=2, tr=16-6=10, br=10, bl=2.
    tree.node_mut(parent)
        .unwrap()
        .edit_style(|s| s.direction = LayoutDirection::Rtl)
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 120.0])));
    extract_draw_list(&tree, parent, &mut text, &mut cache, 1.0, &mut list);
    let expected_rtl = Corners {
        top_left: 2.0,
        top_right: 10.0,
        bottom_right: 10.0,
        bottom_left: 2.0,
    };
    assert_eq!(tree.resolved_corners(child), expected_rtl);
    assert_eq!(quad_corners(&list)[1], expected_rtl);
}

// ============================================================================
// Deliverable 3: Split Rendered-Host Typography (NodeTypographySlots == 8 B)
//                vs Lexical ThemeScope + @portal Baseline Reset + .inherit
// ============================================================================

#[test]
fn slot_fill_inherits_rendered_host_typography_while_keeping_lexical_theme_scope() {
    let mut tree = UiTree::new();
    let [light_ctx, dark_ctx] = [ThemeContextId(20), ThemeContextId(21)];
    let schema = TokenSchemaId(2);
    let ink_slot = TokenSlotId(0);
    let size_slot = TokenSlotId(1);
    let mask = [1 << schema.0, 0, 0, 0];

    let ink_ref = InkSlotId::from_token(schema, ink_slot);
    tree.set_themed_paint_ink(Some(light_ctx), PaintInkRef(ink_ref.0), DARK_INK);
    tree.set_themed_paint_ink(Some(dark_ctx), PaintInkRef(ink_ref.0), WHITE);
    assert!(tree.set_theme_metric_token(
        light_ctx,
        schema,
        size_slot,
        ThemeMetricValue::Length(Length::Px(14.0)),
    ));
    assert!(tree.set_theme_metric_token(
        dark_ctx,
        schema,
        size_slot,
        ThemeMetricValue::Length(Length::Px(12.0)),
    ));

    let root = tree.spawn(NodeKind::Box, fixed_box(300.0, 200.0));
    let light_scope = tree.mount_theme_scope(root, light_ctx, mask).unwrap();
    let caller = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    assert!(tree.set_node_typography(
        caller,
        TextMetrics {
            font_size: MetricField::Literal(Length::Px(16.0)),
            ..TextMetrics::default()
        },
        ink_ref,
        Flags::OVERRIDE_COLOR | Flags::OVERRIDE_FONT_SIZE,
    ));

    // Inverted dark Tooltip surface with its own dark theme scope and token ink.
    let tooltip = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let dark_scope = tree.mount_theme_scope(tooltip, dark_ctx, mask).unwrap();
    assert!(tree.set_node_typography(
        tooltip,
        TextMetrics {
            font_size: MetricField::Token(schema, size_slot),
            ..TextMetrics::default()
        },
        ink_ref,
        Flags::OVERRIDE_COLOR | Flags::OVERRIDE_FONT_SIZE,
    ));

    // Caller's slot fill text("Hint") is physically rendered inside `tooltip`,
    // while lexically parented to `caller` via `set_node_theme_parent`.
    let fill = tree
        .spawn_child(tooltip, NodeKind::Text("Hint".into()), NodeStyle::default())
        .unwrap();
    assert!(tree.set_node_theme_parent(fill, Some(caller)));

    // ThemeScope remains strictly lexical (caller's light_scope)!
    assert_eq!(tree.node_theme_scope(fill), Some(light_scope));
    assert_eq!(
        tree.node_theme_context_for_schema(fill, schema),
        Some(light_ctx)
    );
    assert_eq!(tree.node_theme_scope(tooltip), Some(dark_scope));

    // Rendered-host typography inherits from `tooltip` (WHITE ink + 12px font size)!
    assert_eq!(tree.node_foreground(caller), DARK_INK);
    assert_eq!(tree.node_foreground(tooltip), WHITE);
    assert_eq!(tree.node_foreground(fill), WHITE);
    assert_eq!(tree.effective_font_size(fill), Some(Length::Px(12.0)));
    assert_eq!(
        tree.node_typography_slots(fill),
        tree.node_typography_slots(tooltip)
    );

    // Explicit TextColorSpec::Transparent overrides inherited WHITE to Color::TRANSPARENT.
    assert_eq!(tree.node_text_color_spec(fill), TextColorSpec::Inherit);
    assert!(
        tree.node_mut(fill)
            .unwrap()
            .set_text_color_spec(TextColorSpec::Transparent)
            .unwrap()
    );
    assert_eq!(tree.node_text_color_spec(fill), TextColorSpec::Transparent);
    assert_eq!(tree.node_foreground(fill), Color::TRANSPARENT);

    // Explicit color overrides inherited WHITE to ACCENT_INK.
    assert!(
        tree.node_mut(fill)
            .unwrap()
            .set_text_color_spec(TextColorSpec::Explicit(ACCENT_INK))
            .unwrap()
    );
    assert_eq!(
        tree.node_text_color_spec(fill),
        TextColorSpec::Explicit(ACCENT_INK)
    );
    assert_eq!(tree.node_foreground(fill), ACCENT_INK);

    // Explicit `.inherit` via property restores rendered host's WHITE ink!
    assert!(
        tree.node_mut(fill)
            .unwrap()
            .apply_property("color", &UiValue::from("inherit"))
    );
    assert_eq!(tree.node_text_color_spec(fill), TextColorSpec::Inherit);
    assert_eq!(tree.node_foreground(fill), WHITE);

    // Switching tooltip's dark theme font-size token remeasures projected slot fill!
    let dark_v2 = ThemeContextId(22);
    assert!(tree.set_theme_metric_token(
        dark_v2,
        schema,
        size_slot,
        ThemeMetricValue::Length(Length::Px(18.0)),
    ));
    tree.clear_dirty();
    assert!(tree.switch_theme_scope(
        dark_scope,
        dark_v2,
        ThemeScopeDiff {
            metrics: mask,
            ..Default::default()
        },
    ));
    assert!(tree.dirty_flags(fill).contains(DirtyFlags::LAYOUT));
    assert_eq!(tree.effective_font_size(fill), Some(Length::Px(18.0)));
}

#[test]
fn portal_root_resets_typography_to_theme_baseline_while_retaining_lexical_scope() {
    let mut tree = UiTree::new();
    let light_ctx = ThemeContextId(30);
    let schema = TokenSchemaId(2);
    let mask = [1 << schema.0, 0, 0, 0];

    let surface = tree.spawn(NodeKind::Box, fixed_box(320.0, 240.0));
    let root_scope = tree.mount_theme_scope(surface, light_ctx, mask).unwrap();
    // Establish root theme_baseline: 14px + BASELINE_INK.
    tree.node_mut(surface)
        .unwrap()
        .set_text_color(BASELINE_INK)
        .unwrap();
    assert!(tree.project_node_typography(
        surface,
        TextMetrics {
            font_size: MetricField::Literal(Length::Px(14.0)),
            ..TextMetrics::default()
        },
        Flags::OVERRIDE_COLOR | Flags::OVERRIDE_FONT_SIZE,
    ));

    // Inverted dark banner inside surface: 28px + WHITE.
    let banner = tree
        .spawn_child(surface, NodeKind::Box, fixed_box(200.0, 60.0))
        .unwrap();
    tree.node_mut(banner)
        .unwrap()
        .set_text_color(WHITE)
        .unwrap();
    assert!(tree.project_node_typography(
        banner,
        TextMetrics {
            font_size: MetricField::Literal(Length::Px(28.0)),
            ..TextMetrics::default()
        },
        Flags::OVERRIDE_COLOR | Flags::OVERRIDE_FONT_SIZE,
    ));

    // Portal node lexically inside `banner`.
    let portal = tree
        .spawn_child(banner, NodeKind::Box, fixed_box(120.0, 40.0))
        .unwrap();
    let portal_label = tree
        .spawn_child(
            portal,
            NodeKind::Text("Popover".into()),
            NodeStyle::default(),
        )
        .unwrap();

    // Before opening as portal: inherits banner's 28px + WHITE.
    assert_eq!(tree.node_foreground(portal_label), WHITE);
    assert_eq!(
        tree.effective_font_size(portal_label),
        Some(Length::Px(28.0))
    );

    tree.layout(LayoutPass::new(ViewportMetrics::new([320.0, 240.0])));
    let host = tree
        .capture_portal_host(surface, surface, PortalClip::Surface, PortalModal::Local)
        .unwrap();
    let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
    tree.open_presentation(OpenPresentation::portal_overlay(
        host,
        Layer::new(portal, LayerKind::Persistent),
        seat,
    ))
    .unwrap();

    // After opening as @portal: resets typography cleanly to root_scope's theme_baseline!
    assert_eq!(tree.node_theme_scope(portal), Some(root_scope));
    assert_eq!(tree.node_theme_scope(portal_label), Some(root_scope));
    assert_eq!(tree.node_foreground(portal_label), BASELINE_INK);
    assert_eq!(
        tree.effective_font_size(portal_label),
        Some(Length::Px(14.0))
    );

    // Measurement callback observes the reset 14px baseline.
    let mut observed_size = None;
    let mut measure_fn = |id, _: &NodeKind, style: ResolvedTextStyle<'_>, _, _| {
        if id == portal_label {
            observed_size = Some(style.font_size);
        }
        Size::new(style.font_size, style.font_size)
    };
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([320.0, 240.0])).with_measure(&mut measure_fn),
    );
    assert_eq!(observed_size, Some(14.0));

    // If portal itself overrides color (e.g. dark Tooltip portal), children & slot fills inside
    // keep the reset 14px font_size while inheriting the portal's rendered host ink!
    assert!(
        tree.node_mut(portal)
            .unwrap()
            .set_text_color_spec(TextColorSpec::Explicit(ACCENT_INK))
            .unwrap()
    );
    assert_eq!(tree.node_foreground(portal_label), ACCENT_INK);
    assert_eq!(
        tree.effective_font_size(portal_label),
        Some(Length::Px(14.0))
    );

    // Warmed steady-state typography color toggling allocates 0 B!
    let cycle = |tree: &mut UiTree| {
        assert!(
            tree.node_mut(portal_label)
                .unwrap()
                .set_text_color_spec(TextColorSpec::Transparent)
                .unwrap()
        );
        assert_eq!(tree.node_foreground(portal_label), Color::TRANSPARENT);
        assert!(
            tree.node_mut(portal_label)
                .unwrap()
                .set_text_color_spec(TextColorSpec::Inherit)
                .unwrap()
        );
        assert_eq!(tree.node_foreground(portal_label), ACCENT_INK);
    };
    cycle(&mut tree);
    cycle(&mut tree);
    let allocs = measure(|| {
        for _ in 0..16 {
            cycle(&mut tree);
        }
    });
    assert_eq!(allocs.bytes_total, 0, "{allocs:?}");
    assert_eq!(allocs.count_total, 0, "{allocs:?}");
}

// ============================================================================
// Deliverable 4: HitMode::Auto Safe Leaf Default Infrastructure
// ============================================================================

#[test]
fn hit_mode_auto_skips_decorative_icons_and_sprites_but_hits_interactive_and_explicit_modes() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, fixed_box(200.0, 100.0));
    let button = tree
        .spawn_child(root, NodeKind::Box, fixed_box(120.0, 48.0))
        .unwrap();

    // Freeze A default (HitMode::Solid): icon hits normally by default.
    let legacy_icon = tree
        .spawn_child(button, sample_icon(), fixed_box(24.0, 24.0))
        .unwrap();
    // Opt-in HitMode::Auto decorative icon and sprite inside button.
    let auto_icon = tree
        .spawn_child(
            button,
            sample_icon(),
            fixed_box(24.0, 24.0).with(|s| s.hit_mode = HitMode::Auto),
        )
        .unwrap();
    let auto_sprite = tree
        .spawn_child(
            button,
            sample_sprite(),
            fixed_box(24.0, 24.0).with(|s| s.hit_mode = HitMode::Auto),
        )
        .unwrap();
    // Non-leaf Box with HitMode::Auto still resolves to HitMode::Solid and hits normally.
    let auto_box = tree
        .spawn_child(
            button,
            NodeKind::Box,
            fixed_box(24.0, 24.0).with(|s| s.hit_mode = HitMode::Auto),
        )
        .unwrap();

    for (node, rect) in [
        (root, Rect::new(0.0, 0.0, 200.0, 100.0)),
        (button, Rect::new(0.0, 0.0, 120.0, 48.0)),
        (legacy_icon, Rect::new(0.0, 0.0, 24.0, 24.0)),
        (auto_icon, Rect::new(24.0, 0.0, 24.0, 24.0)),
        (auto_sprite, Rect::new(48.0, 0.0, 24.0, 24.0)),
        (auto_box, Rect::new(72.0, 0.0, 24.0, 24.0)),
    ] {
        tree.node_mut(node).unwrap().set_bounds(rect).unwrap();
    }

    assert_eq!(tree.resolve_effective_hit_mode(legacy_icon), HitMode::Solid);
    assert_eq!(tree.resolve_effective_hit_mode(auto_icon), HitMode::None);
    assert_eq!(tree.resolve_effective_hit_mode(auto_sprite), HitMode::None);
    assert_eq!(tree.resolve_effective_hit_mode(auto_box), HitMode::Solid);

    assert_eq!(tree.hit_test(root, [12.0, 12.0]), Some(legacy_icon));
    // Decorative auto icon & sprite pass pointer hits through to enclosing button!
    assert_eq!(tree.hit_test(root, [36.0, 12.0]), Some(button));
    assert_eq!(tree.hit_test(root, [60.0, 12.0]), Some(button));
    // DevTools inspection still picks decorative icons/sprites.
    assert_eq!(tree.inspect_hit_test(root, [36.0, 12.0]), Some(auto_icon));
    assert_eq!(tree.inspect_hit_test(root, [60.0, 12.0]), Some(auto_sprite));
    // Box with HitMode::Auto hits itself.
    assert_eq!(tree.hit_test(root, [84.0, 12.0]), Some(auto_box));

    // Non-pointer handler (KeyDown) does NOT make decorative icon pointer-hittable.
    let owner = Arc::new(());
    tree.set_authored_event_handlers(
        auto_icon,
        &[(EventKind::KeyDown, 1)],
        Arc::downgrade(&owner),
    );
    assert_eq!(tree.resolve_effective_hit_mode(auto_icon), HitMode::None);
    assert_eq!(tree.hit_test(root, [36.0, 12.0]), Some(button));

    // Pointer handler (`Click`) makes HitMode::Auto icon hit-test normally!
    tree.set_authored_event_handlers(auto_icon, &[(EventKind::Click, 2)], Arc::downgrade(&owner));
    assert_eq!(tree.resolve_effective_hit_mode(auto_icon), HitMode::Solid);
    assert_eq!(tree.hit_test(root, [36.0, 12.0]), Some(auto_icon));

    // Removing the pointer handler returns it to HitMode::None.
    tree.set_authored_event_handlers(auto_icon, &[], Arc::downgrade(&owner));
    assert_eq!(tree.resolve_effective_hit_mode(auto_icon), HitMode::None);
    assert_eq!(tree.hit_test(root, [36.0, 12.0]), Some(button));

    // Event action (`PointerDown`) or focusability (`FocusMode::All`) also enables hit-testing.
    tree.set_event_actions(auto_sprite, &[(EventKind::PointerDown, ActionId(7))]);
    assert_eq!(tree.resolve_effective_hit_mode(auto_sprite), HitMode::Solid);
    assert_eq!(tree.hit_test(root, [60.0, 12.0]), Some(auto_sprite));
    tree.set_event_actions(auto_sprite, &[]);
    assert_eq!(tree.resolve_effective_hit_mode(auto_sprite), HitMode::None);

    tree.node_mut(auto_icon)
        .unwrap()
        .edit_style(|s| s.focus_mode = FocusMode::All)
        .unwrap();
    assert_eq!(tree.resolve_effective_hit_mode(auto_icon), HitMode::Solid);
    assert_eq!(tree.hit_test(root, [36.0, 12.0]), Some(auto_icon));
    tree.node_mut(auto_icon)
        .unwrap()
        .edit_style(|s| s.focus_mode = FocusMode::None)
        .unwrap();

    // Explicit HitMode::Bounds hits even the rounded-off corner of a pill icon/box!
    tree.node_mut(auto_icon)
        .unwrap()
        .edit_style(|s| {
            s.corners = Corners::all(12.0);
            s.hit_mode = HitMode::Solid;
        })
        .unwrap();
    // Corner pixel (24.5, 0.5) is outside radius-12 circle -> misses Solid, falls through to button.
    assert_eq!(tree.hit_test(root, [24.5, 0.5]), Some(button));
    tree.node_mut(auto_icon)
        .unwrap()
        .set_hit_mode(HitMode::Bounds)
        .unwrap();
    assert_eq!(tree.resolve_effective_hit_mode(auto_icon), HitMode::Bounds);
    assert_eq!(tree.hit_test(root, [24.5, 0.5]), Some(auto_icon));

    // Explicit HitMode::None excludes a Box from picking.
    tree.node_mut(auto_box)
        .unwrap()
        .set_hit_mode(HitMode::None)
        .unwrap();
    assert_eq!(tree.resolve_effective_hit_mode(auto_box), HitMode::None);
    assert_eq!(tree.hit_test(root, [84.0, 12.0]), Some(button));
}

use fret_core::PointerId;
use fret_core::input::{
    CaptureIntercept, CaptureRule, CursorIcon, DragKindId, DragPayload, DropTarget, DropZones,
    PointerPhase,
};
use fret_core::observe::{CoreFrameStats, UiObserver};
use fret_core::runtime::{LexicalScopeFrame, TextLeafPayload, TextOutline, TextShadow};

#[derive(Default)]
struct Visits(std::sync::Mutex<CoreFrameStats>);
impl UiObserver for Visits {
    fn on_frame(&self, stats: CoreFrameStats) {
        *self.0.lock().unwrap() = stats;
    }
}

fn child(tree: &mut UiTree, parent: NodeId) -> NodeId {
    tree.spawn_child(parent, NodeKind::Box, NodeStyle::default())
        .unwrap()
}
fn contents(tree: &mut UiTree, parent: NodeId) -> NodeId {
    tree.spawn_child(
        parent,
        NodeKind::Box,
        NodeStyle::default().with(|s| s.display = Display::Contents),
    )
    .unwrap()
}

#[test]
fn nested_contents_group_transfers_exclusive_ownership() {
    let mut tree = UiTree::new();
    let outer = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.set_item_group(outer, true);
    let inner = contents(&mut tree, outer);
    let a = child(&mut tree, inner);
    let b = child(&mut tree, inner);
    let end = child(&mut tree, outer);
    assert_eq!(tree.item_group_bounds(outer), Some((a, end)));
    tree.set_item_group(inner, true);
    assert_eq!(tree.item_group_bounds(outer), Some((end, end)));
    assert!(tree.pseudo_state(a).contains(PseudoState::FIRST_ITEM));
    let c = child(&mut tree, inner);
    tree.reorder_children(inner, &[b, c, a]).unwrap();
    assert_eq!(tree.item_group_bounds(inner), Some((b, a)));
    assert!(tree.remove_subtree(a));
    tree.reorder_children(outer, &[end, inner]).unwrap();
    assert_eq!(tree.item_group_bounds(outer), Some((end, end)));
    assert_eq!(tree.item_group_bounds(inner), Some((b, c)));
    assert!(tree.pseudo_state(c).contains(PseudoState::LAST_ITEM));
    tree.set_item_group(outer, false);
    assert!(tree.pseudo_state(b).contains(PseudoState::FIRST_ITEM));
    tree.set_item_group(outer, true);
    tree.set_item_group(inner, false);
    assert_eq!(tree.item_group_bounds(outer), Some((end, c)));
    assert!(!tree.pseudo_state(b).contains(PseudoState::FIRST_ITEM));
    assert!(tree.remove_subtree(c));
    assert_eq!(tree.item_group_bounds(outer), Some((end, b)));
}

#[test]
fn deep_contents_boundaries_ignore_long_ineligible_runs_without_allocating() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.set_item_group(root, true);
    let gap = |tree: &mut UiTree| {
        for i in 0..1024 {
            tree.spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| match i % 3 {
                    0 => s.display = Display::None,
                    1 => s.position = Position::Absolute,
                    _ => s.display = Display::Contents,
                }),
            )
            .unwrap();
        }
    };
    gap(&mut tree);
    let mut wrapper = root;
    for _ in 0..12 {
        wrapper = contents(&mut tree, wrapper);
    }
    let first = child(&mut tree, wrapper);
    gap(&mut tree);
    let mid = child(&mut tree, root);
    gap(&mut tree);
    let last = child(&mut tree, root);
    gap(&mut tree);
    let none = UiValue::from("none");
    let flex = UiValue::from("flex");
    let cycle = |tree: &mut UiTree| {
        for (display, bounds) in [(&none, (mid, mid)), (&flex, (first, last))] {
            for id in [first, last] {
                assert!(
                    tree.node_mut(id)
                        .unwrap()
                        .apply_property("display", display)
                );
            }
            assert_eq!(tree.item_group_bounds(root), Some(bounds));
            tree.clear_dirty();
            let _ = tree.drain_pseudo_dirty(|_| true).count();
        }
    };
    cycle(&mut tree);
    let allocs = measure(|| {
        for _ in 0..12 {
            cycle(&mut tree);
        }
    });
    assert_eq!(allocs.bytes_total, 0, "{allocs:?}");
    let visits = Arc::new(Visits::default());
    tree.set_observer(Some(visits.clone()));
    cycle(&mut tree);
    assert!(tree.remove_subtree(last));
    assert!(tree.remove_subtree(first));
    assert_eq!(tree.item_group_bounds(root), Some((mid, mid)));
    tree.observe_frame(&DrawList::new());
    assert!((1..=42).contains(&visits.0.lock().unwrap().item_group_visits));
}

#[test]
fn retired_parked_item_reenters_flow_without_reveal() {
    let mut tree = UiTree::new();
    let group = tree.spawn(NodeKind::Box, NodeStyle::default());
    let a = child(&mut tree, group);
    let b = child(&mut tree, group);
    tree.set_item_group(group, true);
    let owner = tree.occupant_id(a).unwrap();
    let _ = tree.set_panel_presence(
        owner,
        PanelPresence::Park {
            reserve_layout: true,
        },
    );
    assert_eq!(tree.item_group_bounds(group), Some((b, b)));
    tree.retire_occupant(a).unwrap();
    assert_eq!(tree.item_group_bounds(group), Some((a, b)));
    assert!(tree.pseudo_state(a).contains(PseudoState::FIRST_ITEM));
}

#[test]
fn cancelling_ancestor_exit_restores_reordered_inner_group() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, fixed_box(90., 90.));
    let group = child(&mut tree, root);
    let wrapper = contents(&mut tree, group);
    let a = child(&mut tree, wrapper);
    let b = child(&mut tree, wrapper);
    tree.set_item_group(group, true);
    tree.layout(LayoutPass::new(ViewportMetrics::new([90.; 2])));
    assert!(tree.reserve_exit_snapshots(1));
    let ticket = tree.begin_exit_snapshot(root, 1).unwrap();
    tree.reorder_children(wrapper, &[b, a]).unwrap();
    assert_eq!(tree.item_group_bounds(group), None);
    assert!(tree.cancel_exit_snapshot(ticket));
    assert_eq!(tree.item_group_bounds(group), Some((b, a)));
    assert!(tree.pseudo_state(b).contains(PseudoState::FIRST_ITEM));
    assert!(tree.pseudo_state(a).contains(PseudoState::LAST_ITEM));
}

#[test]
fn exit_watchers_receive_one_final_boundary_state_per_transition() {
    let mut tree = UiTree::new();
    let group = tree.spawn(NodeKind::Box, fixed_box(90., 90.));
    let a = child(&mut tree, group);
    tree.set_item_group(group, true);
    tree.layout(LayoutPass::new(ViewportMetrics::new([90.; 2])));
    tree.watch_pseudo(
        a,
        PseudoState::EXITING | PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM,
    );
    assert!(tree.reserve_exit_snapshots(1));
    let ticket = tree.begin_exit_snapshot(a, 1).unwrap();
    let exiting = tree.pseudo_state(a);
    assert!(exiting.contains(PseudoState::EXITING));
    assert!(!exiting.intersects(PseudoState::FIRST_ITEM | PseudoState::LAST_ITEM));
    assert!(tree.cancel_exit_snapshot(ticket));
    let final_state = tree.pseudo_state(a);
    let (_, pending) = tree.drain_pseudo_changes(|&id| id == a).next().unwrap();
    assert_eq!(
        pending
            .iter()
            .map(|change| change.state)
            .collect::<Vec<_>>(),
        [exiting, final_state]
    );
}

fn draw(tree: &UiTree, root: NodeId) -> DrawList {
    let mut list = DrawList::new();
    extract_draw_list(
        tree,
        root,
        &mut TextLayoutCache::new(),
        &mut PaintCache::new(),
        1.,
        &mut list,
    );
    list
}

#[test]
fn surface_layer_starts_its_own_corner_chain_until_closed() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        fixed_box(160., 100.).with(|s| s.corners = Corners::all(24.)),
    );
    let panel = tree
        .spawn_child(
            root,
            NodeKind::Box,
            fixed_box(60., 60.).with(|s| {
                s.corner_radius_mode = CornerRadiusMode::ParentRadius;
                s.overflow_x = Overflow::Clip;
                s.overflow_y = Overflow::Clip;
                s.decoration = Some(QuadDecoration::default().with(|d| {
                    d.ring_color = ACCENT_INK;
                    d.ring_width = 2.;
                }));
            }),
        )
        .unwrap();
    let content = tree
        .spawn_child(
            panel,
            NodeKind::Box,
            fixed_box(30., 30.).with(|s| s.hit_mode = HitMode::None),
        )
        .unwrap();
    let other = tree
        .spawn_child(
            root,
            NodeKind::Box,
            fixed_box(80., 80.).with(|s| s.corners = Corners::all(9.)),
        )
        .unwrap();
    let view = ViewportMetrics::new([160., 100.]);
    tree.layout(LayoutPass::new(view));
    assert_eq!(tree.resolved_corners(panel), Corners::all(24.));
    tree.open_presentation(OpenPresentation::surface(
        root,
        Layer::new(panel, LayerKind::Persistent),
    ))
    .unwrap();
    tree.layout(LayoutPass::new(view));
    assert_eq!(tree.resolved_corners(panel), Corners::default());
    let bounds = tree.bounds(panel).unwrap();
    assert_eq!(
        tree.hit_test(root, [bounds.x + 0.5, bounds.y + 0.5]),
        Some(panel)
    );
    assert!(tree.point_passes_clips(content, [bounds.x + 0.5, bounds.y + 0.5]));
    let list = draw(&tree, root);
    let ring = list
        .commands()
        .iter()
        .find_map(|cmd| match cmd {
            DrawCmd::SdfQuad {
                paint: Some(id), ..
            } => list.quad_paint(*id).filter(|p| p.decoration.is_some()),
            _ => None,
        })
        .unwrap();
    assert_eq!(ring.corners, Corners::default());
    assert!(list.commands().iter().any(
        |cmd| matches!(cmd,DrawCmd::PushClip(ClipShape::Box(c)) if c.corners==Corners::default())
    ));
    assert!(tree.close_layer(panel));
    tree.unregister_layer(panel);
    assert_eq!(tree.resolved_corners(panel), Corners::all(24.));
    tree.append_child(other, panel).unwrap();
    tree.layout(LayoutPass::new(view));
    assert_eq!(tree.resolved_corners(panel), Corners::all(9.));
    assert_eq!(quad_corners(&draw(&tree, root))[2], Corners::all(9.));
}

#[test]
fn deep_concentric_hit_clip_and_isolated_paint_are_heap_free() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        fixed_box(160., 160.).with(|s| s.corners = Corners::all(36.)),
    );
    let mut leaf = root;
    for i in 0..12 {
        let side = 150. - i as f32 * 4.;
        leaf = tree
            .spawn_child(
                leaf,
                NodeKind::Box,
                fixed_box(side, side).with(|s| {
                    s.corner_radius_mode = CornerRadiusMode::Concentric;
                    s.padding = EdgeInsets::all(Length::Px(1.));
                    if i == 10 {
                        s.overflow_x = Overflow::Clip;
                        s.overflow_y = Overflow::Clip;
                        s.opacity = 0.6;
                    }
                }),
            )
            .unwrap();
    }
    tree.layout(LayoutPass::new(ViewportMetrics::new([160.; 2])));
    assert_eq!(tree.resolved_corners(leaf), Corners::all(25.));
    let mut list = DrawList::new();
    let mut cache = PaintCache::new();
    let mut text = TextLayoutCache::new();
    let mut frame = || {
        assert!(tree.point_passes_clips(leaf, [50.; 2]));
        assert_eq!(tree.hit_test(root, [50.; 2]), Some(leaf));
        extract_draw_list(&tree, root, &mut text, &mut cache, 1., &mut list);
    };
    frame();
    frame();
    let allocs = measure(|| {
        for _ in 0..12 {
            frame();
        }
    });
    assert_eq!(allocs.bytes_total, 0, "{allocs:?}");
    assert_eq!(quad_corners(&list).last(), Some(&Corners::all(25.)));
}

#[test]
fn exit_corners_freeze_against_live_parent_and_thaw_on_cancel() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        fixed_box(120., 120.).with(|s| s.corners = Corners::all(24.)),
    );
    let panel = tree
        .spawn_child(
            root,
            NodeKind::Box,
            fixed_box(80., 80.).with(|s| s.corner_radius_mode = CornerRadiusMode::Concentric),
        )
        .unwrap();
    let view = ViewportMetrics::new([120.; 2]);
    tree.layout(LayoutPass::new(view));
    assert!(tree.reserve_exit_snapshots(1));
    let ticket = tree.begin_exit_snapshot(panel, 1).unwrap();
    tree.node_mut(root)
        .unwrap()
        .edit_style(|s| {
            s.corners = Corners::all(16.);
            s.padding = EdgeInsets::all(Length::Px(3.));
            s.border_width = 1.;
            s.border_color = DARK_INK;
        })
        .unwrap();
    tree.layout(LayoutPass::new(view));
    assert_eq!(tree.resolved_corners(panel), Corners::all(24.));
    assert_eq!(
        quad_corners(&draw(&tree, root)).last(),
        Some(&Corners::all(24.))
    );
    assert!(tree.cancel_exit_snapshot(ticket));
    tree.layout(LayoutPass::new(view));
    assert_eq!(tree.resolved_corners(panel), Corners::all(12.));
    let ticket = tree.begin_exit_snapshot(panel, 1).unwrap();
    assert!(tree.set_exit_snapshot_remaining_tracks(ticket, 0));
    tree.begin_frame();
    assert!(tree.kind(panel).is_none());
}

#[test]
fn invalid_radius_edits_preserve_mode_and_dirty_flags() {
    let mut tree = UiTree::new();
    for name in [
        "radius",
        "radius-top-left",
        "radius-start",
        "radius-bottom-right",
    ] {
        let mut style =
            fixed_box(30., 30.).with(|s| s.corner_radius_mode = CornerRadiusMode::Concentric);
        let bad = UiValue::from("invalid");
        assert!(!style.apply_property(name, &bad));
        assert_eq!(style.corner_radius_mode, CornerRadiusMode::Concentric);
        let id = tree.spawn(NodeKind::Box, style);
        tree.clear_dirty();
        assert!(!tree.node_mut(id).unwrap().apply_property(name, &bad));
        assert_eq!(tree.corner_radius_mode(id), CornerRadiusMode::Concentric);
        assert!(tree.dirty_flags(id).is_empty());
    }
}

const SCHEMA: TokenSchemaId = TokenSchemaId(2);
const MASK: [u64; 4] = [4, 0, 0, 0];
fn token_ink() -> InkSlotId {
    InkSlotId::from_token(SCHEMA, TokenSlotId(0))
}
fn token_metrics() -> TextMetrics {
    TextMetrics {
        font_size: MetricField::Token(SCHEMA, TokenSlotId(1)),
        ..Default::default()
    }
}
fn projection() -> (UiTree, NodeId, NodeId, NodeId) {
    let mut tree = UiTree::new();
    for (ctx, size, color) in [(1, 12., DARK_INK), (2, 18., WHITE), (3, 26., ACCENT_INK)] {
        tree.set_themed_paint_ink(Some(ThemeContextId(ctx)), PaintInkRef(token_ink().0), color);
        assert!(tree.set_theme_metric_token(
            ThemeContextId(ctx),
            SCHEMA,
            TokenSlotId(1),
            ThemeMetricValue::Length(Length::Px(size))
        ));
    }
    let root = tree.spawn(NodeKind::Box, fixed_box(300., 100.));
    let outer = tree
        .mount_theme_scope(root, ThemeContextId(1), MASK)
        .unwrap();
    let caller = child(&mut tree, root);
    let host = child(&mut tree, root);
    tree.mount_theme_scope(host, ThemeContextId(2), MASK)
        .unwrap();
    assert!(tree.set_node_typography(
        root,
        token_metrics(),
        token_ink(),
        Flags::OVERRIDE_FONT_SIZE | Flags::OVERRIDE_COLOR
    ));
    let fill = tree
        .spawn_child(host, NodeKind::Text("W".into()), NodeStyle::default())
        .unwrap();
    assert!(tree.set_node_theme_parent(fill, Some(caller)));
    assert!(tree.bind_node_theme_frame(fill, &LexicalScopeFrame::new(outer), 0));
    (tree, root, host, fill)
}
fn measured_sizes(tree: &mut UiTree, target: NodeId) -> Vec<f32> {
    let mut sizes = Vec::new();
    let mut callback = |id, _: &NodeKind, style: ResolvedTextStyle<'_>, _, _| {
        if id == target {
            sizes.push(style.font_size);
        }
        Size::new(style.font_size, style.font_size)
    };
    tree.layout(LayoutPass::new(ViewportMetrics::new([300., 100.])).with_measure(&mut callback));
    sizes
}

#[test]
fn projected_fields_use_the_nested_receiver_scope_until_locally_overridden() {
    let (mut tree, _, host, fill) = projection();
    assert_eq!(tree.node_foreground(host), WHITE);
    assert_eq!(tree.node_foreground(fill), tree.node_foreground(host));
    assert_eq!(tree.effective_font_size(host), Some(Length::Px(18.)));
    assert_eq!(
        tree.effective_font_size(fill),
        tree.effective_font_size(host)
    );
    assert_eq!(measured_sizes(&mut tree, fill).last(), Some(&18.));
    assert!(tree.set_node_typography(
        fill,
        token_metrics(),
        token_ink(),
        Flags::OVERRIDE_FONT_SIZE | Flags::OVERRIDE_COLOR
    ));
    assert_eq!(tree.node_foreground(fill), DARK_INK);
    assert_eq!(measured_sizes(&mut tree, fill).last(), Some(&12.));
    tree.clear_dirty();
    assert!(tree.switch_theme_scope(
        tree.node_theme_scope(host).unwrap(),
        ThemeContextId(3),
        ThemeScopeDiff {
            metrics: MASK,
            ..Default::default()
        }
    ));
    assert!(!tree.dirty_flags(fill).contains(DirtyFlags::LAYOUT));
}

#[test]
fn anchored_fill_remeasures_only_for_its_rendered_metric_dependency() {
    let (mut tree, root, host, fill) = projection();
    assert_eq!(measured_sizes(&mut tree, fill).last(), Some(&18.));
    let before = tree.bounds(fill).unwrap().width;
    tree.clear_dirty();
    let diff = ThemeScopeDiff {
        metrics: MASK,
        ..Default::default()
    };
    assert!(tree.switch_theme_scope(
        tree.node_theme_scope(root).unwrap(),
        ThemeContextId(3),
        diff
    ));
    assert!(!tree.dirty_flags(fill).contains(DirtyFlags::LAYOUT));
    assert!(tree.switch_theme_scope(
        tree.node_theme_scope(host).unwrap(),
        ThemeContextId(3),
        diff
    ));
    assert!(tree.dirty_flags(fill).contains(DirtyFlags::LAYOUT));
    assert_eq!(measured_sizes(&mut tree, fill).last(), Some(&26.));
    assert!(tree.bounds(fill).unwrap().width > before);
}

#[test]
fn theme_switch_visits_only_indexed_metric_readers() {
    let (mut tree, _, host, fill) = projection();
    let unrelated = child(&mut tree, host);
    for _ in 0..2000 {
        child(&mut tree, unrelated);
    }
    let visits = Arc::new(Visits::default());
    tree.set_observer(Some(visits.clone()));
    let scope = tree.node_theme_scope(host).unwrap();
    let diff = ThemeScopeDiff {
        metrics: MASK,
        ..Default::default()
    };
    assert!(tree.switch_theme_scope(scope, ThemeContextId(3), diff));
    tree.observe_frame(&DrawList::new());
    assert_eq!(visits.0.lock().unwrap().typography_visits, 1);
    assert!(tree.remove_subtree(fill));
    assert!(tree.switch_theme_scope(scope, ThemeContextId(2), diff));
    tree.observe_frame(&DrawList::new());
    assert_eq!(visits.0.lock().unwrap().typography_visits, 0);
}

#[test]
fn projected_outline_and_shadow_keep_the_leaf_theme() {
    let (mut tree, root, _, fill) = projection();
    assert!(tree.set_node_text_leaf_options(
        fill,
        TextLeafPayload::default().with(|payload| {
            payload.text_outline = Some(TextOutline {
                width: 2.,
                color: token_ink(),
            });
            payload.text_shadow = Some(TextShadow {
                offset: [1., 1.],
                blur: 0.,
                color: token_ink(),
            });
        })
    ));
    let mut text = TextLayoutCache::new();
    assert_eq!(text.register_font_bytes(font_test_data::AHEM), 1);
    tree.layout(LayoutPass::new(ViewportMetrics::new([300., 100.])).with_text(&mut text, 1.));
    let mut list = DrawList::new();
    extract_draw_list(
        &tree,
        root,
        &mut text,
        &mut PaintCache::new(),
        1.,
        &mut list,
    );
    let colors: Vec<_> = list
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            DrawCmd::GlyphRun { color, .. } => Some(*color),
            _ => None,
        })
        .collect();
    assert_eq!(colors, [DARK_INK, DARK_INK, WHITE]);
}

#[test]
fn legacy_foregrounds_round_trip_across_late_parent_installation() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let a = child(&mut tree, root);
    tree.node_mut(a)
        .unwrap()
        .set_text_color(ACCENT_INK)
        .unwrap();
    let b = tree
        .spawn_child(
            root,
            NodeKind::Text("W".into()),
            NodeStyle::default().with(|s| s.text_color = ACCENT_INK),
        )
        .unwrap();
    let grandchild = child(&mut tree, a);
    assert_eq!(tree.node_foreground(grandchild), ACCENT_INK);
    for id in [a, b] {
        assert_eq!(
            tree.node_text_color_spec(id),
            TextColorSpec::Explicit(ACCENT_INK)
        );
    }
    tree.set_node_text_color_spec(root, TextColorSpec::Explicit(WHITE))
        .unwrap();
    for id in [a, b] {
        assert_eq!(tree.node_foreground(id), ACCENT_INK);
        assert!(
            tree.set_node_text_color_spec(id, TextColorSpec::Inherit)
                .unwrap()
        );
        assert_eq!(tree.node_foreground(id), WHITE);
        tree.node_mut(id)
            .unwrap()
            .set_text_color(Color::BLACK)
            .unwrap();
        assert_eq!(
            tree.node_text_color_spec(id),
            TextColorSpec::Explicit(Color::BLACK)
        );
        assert_eq!(tree.node_foreground(id), Color::BLACK);
    }
}

#[test]
fn ink_changes_preserve_measurements_and_layout() {
    let (mut tree, _, host, fill) = projection();
    assert!(!measured_sizes(&mut tree, fill).is_empty());
    let bounds = tree.bounds(fill);
    for node in [fill, host] {
        for spec in [TextColorSpec::Transparent, TextColorSpec::Inherit] {
            tree.clear_dirty();
            assert!(tree.set_node_text_color_spec(node, spec).unwrap());
            assert!(!tree.dirty_flags(fill).contains(DirtyFlags::LAYOUT));
            assert!(!tree.dirty_flags(node).contains(DirtyFlags::LAYOUT));
            assert!(measured_sizes(&mut tree, fill).is_empty());
            assert_eq!(tree.bounds(fill), bounds);
        }
    }
}

fn capture(events: CaptureIntercept) -> CaptureRule {
    CaptureRule {
        events,
        action: None,
        stop: true,
    }
}
fn drop_target() -> DropTarget {
    DropTarget {
        accepts: [DragKindId(7)].into_iter().collect(),
        zones: DropZones::Vertical,
        allow_ui_descendant: false,
    }
}
fn auto_icon(tree: &mut UiTree, root: NodeId) -> NodeId {
    tree.spawn_child(
        root,
        sample_icon(),
        fixed_box(24., 24.).with(|s| s.hit_mode = HitMode::Auto),
    )
    .unwrap()
}

#[test]
fn auto_ignores_key_capture_and_expired_drag_owners() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, fixed_box(90., 90.));
    let icon = auto_icon(&mut tree, root);
    tree.set_capture_rules(icon, &[capture(CaptureIntercept::KEY)]);
    assert!(!tree.has_pointer_event_handler(icon));
    for source in [true, false] {
        let owner = Arc::new(());
        if source {
            tree.set_owned_drag_source(
                icon,
                Some(DragPayload::new(DragKindId(7), 1)),
                Arc::downgrade(&owner),
            );
        } else {
            tree.set_owned_drop_target(icon, Some(drop_target()), Arc::downgrade(&owner));
        }
        assert_eq!(tree.resolve_effective_hit_mode(icon), HitMode::Solid);
        drop(owner);
        assert_eq!(tree.resolve_effective_hit_mode(icon), HitMode::None);
    }
}

#[test]
fn stationary_pointer_tracks_auto_registrations_in_both_directions() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, fixed_box(90., 90.));
    let icon = auto_icon(&mut tree, root);
    tree.node_mut(icon)
        .unwrap()
        .set_cursor(Some(CursorIcon::Pointer))
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([90.; 2])));
    let mouse = PointerId::Mouse;
    let _ = tree.dispatch(
        root,
        PointerPhase::Move([0.; 2]).at(mouse, [10.; 2]),
        Default::default(),
    );
    tree.reconcile_active_pointer_hover();
    assert_eq!(tree.cursor_icon(mouse), CursorIcon::Default);
    for route in 0..7 {
        for enabled in [true, false] {
            match route {
                0 => tree.set_control_focus_mode(icon, enabled.then_some(FocusMode::All)),
                1 => tree.set_control_activation(icon, enabled),
                2 | 3 => tree.set_capture_rules(
                    icon,
                    &[capture(if !enabled {
                        CaptureIntercept::KEY
                    } else if route == 2 {
                        CaptureIntercept::POINTER
                    } else {
                        CaptureIntercept::WHEEL
                    })],
                ),
                4 => {
                    tree.set_drag_source(icon, enabled.then(|| DragPayload::new(DragKindId(7), 1)))
                }
                5 => tree.set_drop_target(icon, enabled.then(drop_target)),
                _ => tree.set_text_clear_target(icon, enabled.then_some(root)),
            }
            assert!(
                tree.has_pending_pointer_hover(),
                "route {route}, enabled {enabled}"
            );
            tree.reconcile_active_pointer_hover();
            assert_eq!(
                tree.pseudo_state(icon).contains(PseudoState::HOVERED),
                enabled
            );
            assert_eq!(
                tree.cursor_icon(mouse),
                if enabled {
                    CursorIcon::Pointer
                } else {
                    CursorIcon::Default
                }
            );
        }
    }
}

#[test]
fn scoped_metric_dependencies_follow_resolved_units_across_switches() {
    let (mut tree, _, host, fill) = projection();
    let probe = |tree: &mut UiTree, width: f32| {
        let mut sizes = Vec::new();
        let mut measure = |id, _: &NodeKind, style: ResolvedTextStyle<'_>, _, _| {
            if id == fill {
                sizes.push(style.font_size);
            }
            Size::new(style.font_size, style.font_size)
        };
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([width, 100.])).with_measure(&mut measure),
        );
        sizes
    };
    assert_eq!(probe(&mut tree, 300.).last(), Some(&18.));
    assert!(probe(&mut tree, 400.).is_empty());
    let scope = tree.node_theme_scope(host).unwrap();
    let diff = ThemeScopeDiff {
        metrics: MASK,
        ..Default::default()
    };
    assert!(tree.set_theme_metric_token(
        ThemeContextId(4),
        SCHEMA,
        TokenSlotId(1),
        ThemeMetricValue::Length(Length::Vw(5.))
    ));
    assert!(tree.switch_theme_scope(scope, ThemeContextId(4), diff));
    assert_eq!(probe(&mut tree, 400.).last(), Some(&20.));
    assert_eq!(probe(&mut tree, 500.).last(), Some(&25.));
    assert!(tree.switch_theme_scope(scope, ThemeContextId(2), diff));
    assert_eq!(probe(&mut tree, 500.).last(), Some(&18.));
    assert!(probe(&mut tree, 600.).is_empty());
}
