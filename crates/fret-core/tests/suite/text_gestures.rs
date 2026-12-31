use std::sync::Arc;

use fret_core::{
    ActionId, ChangeSource, CommitPolicy, CursorIcon, EventKind, InputEvent, Modifiers, NodeId,
    NodeKind, NodeStyle, PathId, PointerButton, PointerId, PseudoState, UiAction, UiTree,
    Utf16Range, WakeDemand, WriteBinding,
    input::PointerPhase,
    layout::{LayoutPass, Length, Overflow, ViewportMetrics},
    paint::{PaintCache, extract_draw_list},
    text::{RichText, TextEditConfig, TextLayoutCache},
};
use fret_render::{DrawCmd, DrawList, Rect};

fn view(tree: &mut UiTree) -> TextLayoutCache {
    let mut text = TextLayoutCache::new();
    assert_eq!(text.register_font_bytes(font_test_data::AHEM), 1);
    tree.layout(LayoutPass::new(ViewportMetrics::new([340.0, 200.0])).with_text(&mut text, 1.0));
    text
}

fn at(tree: &UiTree, id: NodeId, utf16: usize, text: &mut TextLayoutCache) -> [f32; 2] {
    let rect = tree
        .bounds_for_range_utf16(id, Utf16Range::new(utf16, utf16), text)
        .unwrap();
    [rect.x + 1.0, rect.y + 0.5 * rect.height]
}

fn click(tree: &mut UiTree, surface: NodeId, point: [f32; 2]) {
    for phase in [
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        let _ = tree.dispatch(
            surface,
            phase.at(PointerId::Mouse, point),
            Default::default(),
        );
    }
}

#[test]
fn local_pointer_focus_places_the_caret_under_a_keep_prior_ancestor() {
    use fret_core::FocusOnPointer;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let editor = field(&mut tree, "ABCD");
    tree.append_child(root, editor).unwrap();
    let mut text = view(&mut tree);
    tree.set_focus_on_pointer(root, FocusOnPointer::KeepPrior);
    assert!(tree.set_focus_in(root, editor));
    assert!(tree.set_text_selection_utf16(editor, [0; 2]));
    text.refresh_editor(&mut tree, root, editor).unwrap();
    let point = at(&tree, editor, 2, &mut text);
    click(&mut tree, root, point);
    assert_eq!(
        tree.selected_range_utf16(editor),
        Some(Utf16Range::new(0, 0))
    );

    tree.set_focus_on_pointer(editor, FocusOnPointer::Local);
    assert_eq!(tree.focus_on_pointer(editor), FocusOnPointer::Local);
    let _ = tree.tick_caret(1.0);
    click(&mut tree, root, point);
    assert_eq!(tree.focused(), Some(editor));
    assert_eq!(
        tree.selected_range_utf16(editor),
        Some(Utf16Range::new(2, 2))
    );
}

#[test]
fn native_editor_owns_pointer_focus_before_a_row_redirect() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.focus_mode = fret_core::FocusMode::All;
        }),
    );
    let row = tree.spawn(NodeKind::Box, NodeStyle::default());
    let editor = field(&mut tree, "ABCD");
    tree.append_child(root, row).unwrap();
    tree.append_child(row, editor).unwrap();
    tree.set_control_pointer_focus(row, Some(root));
    let mut text = view(&mut tree);
    assert!(tree.set_focus_in(root, root));
    let point = at(&tree, editor, 2, &mut text);
    click(&mut tree, root, point);
    assert_eq!(tree.focused(), Some(editor));
    assert_eq!(
        tree.selected_range_utf16(editor),
        Some(Utf16Range::new(2, 2))
    );
    tree.set_control_pointer_focus(editor, Some(root));
    click(&mut tree, root, point);
    assert_eq!(tree.focused(), Some(root));
}

fn field(tree: &mut UiTree, value: &str) -> NodeId {
    let id = tree.spawn(
        NodeKind::Text(value.into()),
        NodeStyle::default().with(|style| {
            style.width = Length::Px(270.0);
            style.height = Length::Px(90.0);
            style.focus_mode = fret_core::FocusMode::All;
        }),
    );
    tree.set_text_input(
        id,
        Some(TextEditConfig::default().with(|config| config.multiline = true)),
    );
    assert!(tree.set_focus_in(id, id));
    id
}

#[test]
fn pointer_selection_uses_the_current_origin_after_an_ancestor_moves() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let text = tree
        .spawn_child(
            root,
            NodeKind::Text("ABCD".into()),
            NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::All),
        )
        .unwrap();
    tree.set_text_selectable(text, true);
    tree.node_mut(root)
        .and_then(|mut node| node.set_bounds(Rect::new(0.0, 0.0, 120.0, 60.0)))
        .unwrap();
    tree.node_mut(text)
        .and_then(|mut node| node.set_bounds(Rect::new(10.0, 5.0, 90.0, 30.0)))
        .unwrap();
    let local = tree.local_bounds(text).unwrap();
    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
    cache.refresh_editor(&mut tree, root, text).unwrap();
    assert_eq!(tree.focused(), None);

    tree.node_mut(root)
        .and_then(|mut node| node.set_bounds(Rect::new(160.0, 10.0, 120.0, 60.0)))
        .unwrap();
    assert_eq!(tree.local_bounds(text), Some(local));
    click(&mut tree, root, [203.0, 24.0]);
    assert_eq!(tree.focused(), Some(text));
    assert_eq!(tree.selected_range_utf16(text), Some(Utf16Range::new(2, 2)));
}

#[test]
fn read_only_text_can_drag_copy_and_autoscroll_until_release() {
    for (multiline, outside) in [(false, [84.0, 9.0]), (true, [8.0, 54.0])] {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let draft = if multiline { "a b\n" } else { "1234567890" }.repeat(20);
        let id = tree
            .spawn_child(
                root,
                NodeKind::Text(draft.clone().into()),
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(48.0);
                    style.height = Length::Px(26.0);
                    style.focus_mode = fret_core::FocusMode::All;
                }),
            )
            .unwrap();
        tree.set_text_input(
            id,
            Some(TextEditConfig::default().with(|config| config.multiline = multiline)),
        );
        tree.set_pseudo_state(root, PseudoState::READ_ONLY, true);
        let _text = view(&mut tree);

        let mouse = PointerId::Mouse;
        let dispatch = |tree: &mut UiTree, phase: PointerPhase, point| {
            tree.dispatch(root, phase.at(mouse, point), Default::default())
        };
        let start = [2.0, 9.0];
        let _ = dispatch(&mut tree, PointerPhase::Move([0.0; 2]), start);
        assert_eq!(tree.focused(), None);
        assert_eq!(tree.cursor_icon(mouse), CursorIcon::Text);
        assert!(dispatch(&mut tree, PointerPhase::Down(PointerButton::Primary), start).consumed);
        assert_eq!(tree.focused(), Some(id));
        assert!(!tree.is_text_editing(id));
        assert!(dispatch(&mut tree, PointerPhase::Move([32.0; 2]), outside).consumed);
        let first = tree.copy_selection(root).unwrap().len();
        assert!(tree.has_active_animations());
        assert!(tree.tick_animations(0.1));
        let scrolled = tree.copy_selection(root).unwrap().len();
        assert!(scrolled > first, "{multiline}: {first} -> {scrolled}");
        assert!(dispatch(&mut tree, PointerPhase::Up(PointerButton::Primary), outside).consumed);
        assert!(!tree.has_active_animations());
        assert!(!tree.tick_animations(0.1));
        assert_eq!(tree.copy_selection(root), Some(&draft[..scrolled]));
        assert!(!tree.paste_text(root, "x", ChangeSource::Keyboard));
        assert_eq!(tree.text_edit(id).unwrap().draft(), draft);
        assert!(tree.pending_actions().is_empty());
    }
}

fn scrollable_selection() -> (UiTree, NodeId, NodeId, TextLayoutCache) {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(100.0);
            style.height = Length::Px(70.0);
            style.overflow_y = Overflow::Scroll;
        }),
    );
    let editor = tree
        .spawn_child(
            root,
            NodeKind::Text("line\n".repeat(16).into()),
            NodeStyle::default().with(|style| {
                style.height = Length::Px(320.0);
                style.flex_shrink = 0.0;
                style.focus_mode = fret_core::FocusMode::All;
            }),
        )
        .unwrap();
    tree.set_text_selectable(editor, true);
    let text = view(&mut tree);
    (tree, root, editor, text)
}

#[test]
fn held_selection_follows_wheel_and_locked_trackpad_scroll() {
    use fret_core::input::ScrollPhase;
    let (mut tree, root, editor, mut text) = scrollable_selection();
    let (held, delta) = hold_first_line(&mut tree, root, editor, &mut text);
    for (index, phase) in [
        PointerPhase::Wheel(delta, Modifiers::default()),
        PointerPhase::TrackpadScroll(delta, Modifiers::default(), ScrollPhase::Started),
        PointerPhase::TrackpadScroll(delta, Modifiers::default(), ScrollPhase::Moved),
    ]
    .into_iter()
    .enumerate()
    {
        assert!(
            tree.dispatch(root, phase.at(PointerId::Mouse, held), Default::default())
                .consumed
        );
        assert!((tree.scroll_offset(root)[1] - delta[1] * (index + 1) as f32).abs() < 0.01);
        assert_eq!(
            tree.selected_range_utf16(editor),
            Some(Utf16Range::new(0, 5 * (index + 2)))
        );
    }
}

fn hold_drag(tree: &mut UiTree, root: NodeId, start: [f32; 2], held: [f32; 2]) {
    let delta = [held[0] - start[0], held[1] - start[1]];
    for (phase, point) in [
        (PointerPhase::Down(PointerButton::Primary), start),
        (PointerPhase::Move(delta), held),
    ] {
        assert!(
            tree.dispatch(root, phase.at(PointerId::Mouse, point), Default::default())
                .consumed
        );
    }
    assert!(tree.pointer_capture(PointerId::Mouse).is_some());
}

fn hold_first_line(
    tree: &mut UiTree,
    root: NodeId,
    editor: NodeId,
    text: &mut TextLayoutCache,
) -> ([f32; 2], [f32; 2]) {
    let start = at(tree, editor, 0, text);
    let held = at(tree, editor, 5, text);
    hold_drag(tree, root, start, held);
    assert_eq!(
        tree.selected_range_utf16(editor),
        Some(Utf16Range::new(0, 5))
    );
    (held, [0., held[1] - start[1]])
}

#[test]
fn held_selection_only_tracks_committed_trackpad_deltas() {
    use fret_core::ScrollPhase;
    for terminal in [ScrollPhase::Ended, ScrollPhase::Cancelled] {
        let (mut tree, root, editor, mut text) = scrollable_selection();
        let (held, delta) = hold_first_line(&mut tree, root, editor, &mut text);
        for phase in [ScrollPhase::Started, terminal] {
            let event = PointerPhase::TrackpadScroll(delta, Modifiers::default(), phase)
                .at(PointerId::Mouse, held);
            let _ = tree.dispatch(root, event, Default::default());
        }
        let lines = if terminal == ScrollPhase::Ended { 2 } else { 1 };
        assert!((tree.scroll_offset(root)[1] - lines as f32 * delta[1]).abs() < 0.01);
        assert_eq!(
            tree.selected_range_utf16(editor),
            Some(Utf16Range::new(0, 5 * (lines + 1)))
        );
    }
}

#[test]
fn held_selection_follows_bubbled_wheel_and_glide_ticks() {
    use fret_core::{InputDeviceId, WheelBubbleOutcome, input::ControlKeys};
    for glide in [false, true] {
        let (mut tree, root, editor, mut text) = scrollable_selection();
        tree.set_wheel_glide(root, glide);
        tree.set_control_keys(editor, ControlKeys::WHEEL);
        let (held, delta) = hold_first_line(&mut tree, root, editor, &mut text);
        let event = PointerPhase::Wheel(delta, Modifiers::default()).at(PointerId::Mouse, held);
        let response = tree.dispatch(root, event.clone(), Default::default());
        assert_eq!(response.target, Some(editor));
        assert_eq!(tree.scroll_offset(root), [0.; 2]);
        assert_eq!(
            tree.bubble_wheel_after(root, InputDeviceId::DEFAULT, &event, editor, delta),
            WheelBubbleOutcome::Settled { consumed: true }
        );
        if glide {
            assert_eq!(
                tree.selected_range_utf16(editor),
                Some(Utf16Range::new(0, 5))
            );
            let _ = tree.tick_animations(1.);
        }
        assert!((tree.scroll_offset(root)[1] - delta[1]).abs() < 0.01);
        assert_eq!(
            tree.selected_range_utf16(editor),
            Some(Utf16Range::new(0, 10))
        );
    }
}

#[test]
fn unrelated_sibling_and_clamped_wheels_leave_held_selection_unchanged() {
    let (mut tree, port, editor, _) = scrollable_selection();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.flex_direction = fret_core::layout::FlexDirection::Row;
            s.width = Length::Px(200.);
            s.height = Length::Px(70.);
        }),
    );
    tree.append_child(root, port).unwrap();
    let other = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(100.);
                s.height = Length::Px(70.);
                s.overflow_y = Overflow::Scroll;
            }),
        )
        .unwrap();
    let content = tree
        .spawn_child(
            other,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(100.);
                s.height = Length::Px(320.);
                s.flex_shrink = 0.;
            }),
        )
        .unwrap();
    let mut text = view(&mut tree);
    let (held, delta) = hold_first_line(&mut tree, root, editor, &mut text);
    // A stale endpoint makes even an unnecessary refresh observable.
    assert!(tree.set_scroll_offset(port, tree.scroll_limit(port)));
    let sibling = tree.bounds(other).unwrap();
    let point = [sibling.x + 20., sibling.y + 20.];
    assert_eq!(tree.hit_test(root, point), Some(content));
    assert!(tree.scroll_limit(other)[1] > delta[1]);
    for point in [point, held] {
        let event = PointerPhase::Wheel(delta, Modifiers::default()).at(PointerId::Mouse, point);
        let _ = tree.dispatch(root, event, Default::default());
        assert_eq!(
            tree.selected_range_utf16(editor),
            Some(Utf16Range::new(0, 5))
        );
    }
    assert!(tree.scroll_offset(other)[1] > 0.);
    assert_eq!(tree.scroll_offset(port), tree.scroll_limit(port));
}

#[test]
fn lost_capture_or_window_focus_stops_selection_refresh() {
    use fret_core::{InputRoutePolicy, ScrollPhase};
    for blur in [true, false] {
        let (mut tree, root, editor, mut text) = scrollable_selection();
        let (held, delta) = hold_first_line(&mut tree, root, editor, &mut text);
        if blur {
            let _ = tree.dispatch(root, InputEvent::WindowFocus(false), Default::default());
        } else {
            tree.set_active_stack_scope(editor, Some(InputRoutePolicy::EngineOnly));
        }
        assert!(tree.eligible_pointer_captures().next().is_none());
        let selection = tree.selected_range_utf16(editor);
        for phase in [
            PointerPhase::Wheel(delta, Modifiers::default()),
            PointerPhase::TrackpadScroll(delta, Modifiers::default(), ScrollPhase::Started),
        ] {
            let _ = tree.dispatch(root, phase.at(PointerId::Mouse, held), Default::default());
            assert_eq!(tree.selected_range_utf16(editor), selection);
        }
    }
}

#[test]
fn held_selection_tracks_horizontal_scroll_inside_scaled_nested_viewport() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(180.);
            s.height = Length::Px(90.);
            s.overflow_y = Overflow::Scroll;
        }),
    );
    let port = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(100.);
                s.height = Length::Px(160.);
                s.overflow_x = Overflow::Scroll;
                s.flex_shrink = 0.;
            }),
        )
        .unwrap();
    tree.node_mut(port)
        .unwrap()
        .set_transform(fret_core::Transform2d {
            scale: [1.5; 2],
            origin: [0.; 2],
            ..Default::default()
        })
        .unwrap();
    let editor = document_leaf(&mut tree, port, NodeKind::Text("ABCDEFGHIJKL".into()));
    tree.node_mut(editor)
        .unwrap()
        .edit_style(|s| s.flex_shrink = 0.)
        .unwrap();
    let mut text = view(&mut tree);
    let start = at(&tree, editor, 0, &mut text);
    let held = at(&tree, editor, 2, &mut text);
    hold_drag(&mut tree, root, start, held);
    assert_eq!(
        tree.selected_range_utf16(editor),
        Some(Utf16Range::new(0, 2))
    );
    let event = PointerPhase::Wheel([32., 0.], Modifiers::default()).at(PointerId::Mouse, held);
    assert!(tree.dispatch(root, event, Default::default()).consumed);
    assert!(tree.scroll_offset(port)[0] > 0.);
    assert_eq!(tree.scroll_offset(root), [0.; 2]);
    let expected = tree
        .char_index_for_point_utf16(editor, held, &mut text)
        .unwrap();
    assert!(expected > 2);
    assert_eq!(
        tree.selected_range_utf16(editor),
        Some(Utf16Range::new(0, expected))
    );
}

#[test]
fn held_document_selection_follows_a_sibling_scrollport() {
    for collapsed in [false, true] {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default()
                .with(|s| s.flex_direction = fret_core::layout::FlexDirection::Column),
        );
        tree.set_text_selection_scope(root, true);
        let anchor = document_leaf(&mut tree, root, NodeKind::Text("ABCD".into()));
        let port = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.flex_direction = fret_core::layout::FlexDirection::Column;
                    s.height = Length::Px(36.);
                    s.overflow_y = Overflow::Scroll;
                }),
            )
            .unwrap();
        let [first, second] = ["EFGH", "IJKL"].map(|value| {
            let id = document_leaf(&mut tree, port, NodeKind::Text(value.into()));
            tree.node_mut(id)
                .unwrap()
                .edit_style(|s| s.flex_shrink = 0.)
                .unwrap();
            id
        });
        let mut text = view(&mut tree);
        let start = at(&tree, anchor, if collapsed { 4 } else { 1 }, &mut text);
        let offset = if collapsed { 4 } else { 2 };
        let held = at(&tree, first, offset, &mut text);
        if collapsed {
            // The pointer is over a gap until the next selectable leaf scrolls in.
            tree.set_text_selectable(first, false);
        }
        hold_drag(&mut tree, root, start, held);
        if collapsed {
            assert!(tree.document_selection(root).is_none());
            assert_eq!(
                tree.selected_range_utf16(anchor),
                Some(Utf16Range::new(4, 4))
            );
        } else {
            assert_eq!(tree.document_selection(root).unwrap().focus().node(), first);
        }
        let event = PointerPhase::Wheel([0., 36.], Modifiers::default()).at(PointerId::Mouse, held);
        assert!(tree.dispatch(root, event, Default::default()).consumed);
        assert_eq!(tree.scroll_offset(port)[1], 36.);
        let selection = tree.document_selection(root).unwrap();
        assert_eq!(selection.anchor().node(), anchor);
        assert_eq!(
            selection.focus(),
            fret_core::DocumentTextPoint::new(second, offset)
        );
    }
}

#[test]
fn drag_selection_scrolls_the_outer_viewport_past_its_edge_band() {
    let (mut tree, root, _, _text) = scrollable_selection();
    let button = PointerButton::Primary;
    let send = |tree: &mut UiTree, phase: PointerPhase, point| {
        tree.dispatch(root, phase.at(PointerId::Mouse, point), Default::default())
    };
    assert!(send(&mut tree, PointerPhase::Down(button), [4.0, 9.0]).consumed);
    assert!(send(&mut tree, PointerPhase::Move([0.0, 111.0]), [4.0, 120.0]).consumed);
    assert!(tree.has_active_animations());
    assert!(tree.tick_animations(0.05));
    let first = tree.scroll_offset(root)[1];
    assert!(first > 0.0);
    assert!(tree.tick_animations(0.05));
    assert!(tree.scroll_offset(root)[1] > first);
    assert!(send(&mut tree, PointerPhase::Up(button), [4.0, 120.0]).consumed);
    assert!(!tree.has_active_animations());
}

#[test]
fn double_and_triple_click_select_a_word_and_hard_line_and_shift_extends() {
    let mut tree = UiTree::new();
    let id = field(&mut tree, "alpha beta z\nsecond line");
    tree.set_event_actions(id, &[(EventKind::DoubleClick, ActionId(7))]);
    let mut text = view(&mut tree);
    let point = at(&tree, id, 7, &mut text);
    click(&mut tree, id, point);
    assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(7, 7)));
    assert!(tree.pending_actions().is_empty());
    let _ = tree.tick_caret(0.2);
    click(&mut tree, id, point);
    assert_eq!(tree.copy_selection(id), Some("beta"));
    assert!(matches!(
        tree.drain_actions().collect::<Vec<_>>().as_slice(),
        [UiAction::Trigger {
            action: ActionId(7),
            ..
        }]
    ));
    let _ = tree.tick_caret(0.2);
    click(&mut tree, id, point);
    assert_eq!(tree.copy_selection(id), Some("alpha beta z"));
    assert!(tree.pending_actions().is_empty());

    tree.set_input_modifiers(Modifiers {
        shift: true,
        ..Default::default()
    });
    let end = at(&tree, id, 19, &mut text);
    click(&mut tree, id, end);
    assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(0, 19)));
}

#[test]
fn double_click_requires_a_completed_click_within_time_distance_and_target() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let row = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let other = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.node_mut(row)
        .and_then(|mut node| node.set_bounds(Rect::new(0.0, 0.0, 90.0, 20.0)))
        .unwrap();
    tree.node_mut(other)
        .and_then(|mut node| node.set_bounds(Rect::new(0.0, 20.0, 90.0, 20.0)))
        .unwrap();
    tree.set_event_actions(row, &[(EventKind::DoubleClick, ActionId(22))]);
    click(&mut tree, root, [2.0, 10.0]);
    let _ = tree.tick_caret(0.6);
    click(&mut tree, root, [2.0, 10.0]);
    click(&mut tree, root, [14.0, 10.0]);
    click(&mut tree, root, [14.0, 30.0]);
    click(&mut tree, root, [14.0, 10.0]);
    let down = PointerPhase::Down(PointerButton::Primary);
    let _ = tree.dispatch(
        root,
        down.at(PointerId::Mouse, [14.0, 10.0]),
        Default::default(),
    );
    let _ = tree.dispatch(
        root,
        InputEvent::PointerCancel {
            id: PointerId::Mouse,
        },
        Default::default(),
    );
    assert!(tree.pending_actions().is_empty());
    click(&mut tree, root, [14.0, 10.0]);
    click(&mut tree, root, [15.0, 10.0]);
    assert!(
        matches!(tree.pending_actions(), [UiAction::Trigger { source, action: ActionId(22), .. }] if *source == row)
    );
}

fn document_leaf(tree: &mut UiTree, parent: NodeId, kind: NodeKind) -> NodeId {
    let id = tree
        .spawn_child(
            parent,
            kind,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(220.0);
                style.height = Length::Px(36.0);
                style.focus_mode = fret_core::FocusMode::All;
            }),
        )
        .unwrap();
    tree.set_text_selectable(id, true);
    id
}

fn document() -> (UiTree, NodeId, [NodeId; 3]) {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.flex_direction = fret_core::layout::FlexDirection::Column;
            style.width = Length::Px(300.0);
            style.height = Length::Px(180.0);
        }),
    );
    assert!(tree.set_text_selection_scope(root, true));
    assert!(!tree.set_text_selection_scope(root, true));
    let first = document_leaf(&mut tree, root, NodeKind::Text("ABCD".into()));
    let rich = document_leaf(
        &mut tree,
        root,
        NodeKind::RichText(Arc::new(RichText {
            text: "EFGH".into(),
            ..Default::default()
        })),
    );
    let last = document_leaf(&mut tree, root, NodeKind::Text("IJKL".into()));
    (tree, root, [first, rich, last])
}

fn document_key(tree: &mut UiTree, root: NodeId, letter: &str) -> fret_core::InputResponse {
    let stroke = fret_core::KeyStroke::logical(
        fret_core::KeyCode::Character(letter.into()),
        tree.shortcut_platform().primary_modifiers(),
    );
    tree.dispatch(
        root,
        InputEvent::KeyDown {
            stroke,
            repeat: false,
        },
        Default::default(),
    )
}

#[test]
fn document_drag_in_both_directions_copies_and_paints_each_selected_slice() {
    use fret_core::{DirtyFlags, DocumentTextPoint};

    for reverse in [false, true] {
        let (mut tree, root, [first, rich, last]) = document();
        let mut cache = view(&mut tree);
        let start = DocumentTextPoint::new(first, 1);
        let end = DocumentTextPoint::new(last, 2);
        let (anchor, focus) = if reverse { (end, start) } else { (start, end) };
        let from = at(&tree, anchor.node(), anchor.offset(), &mut cache);
        let via = at(&tree, rich, 1, &mut cache);
        let to = at(&tree, focus.node(), focus.offset(), &mut cache);
        let button = PointerButton::Primary;
        tree.clear_dirty();
        let _ = tree.dispatch(
            root,
            PointerPhase::Down(button).at(PointerId::Mouse, from),
            Default::default(),
        );
        for (previous, point) in [(from, via), (via, to)] {
            let phase = PointerPhase::Move([point[0] - previous[0], point[1] - previous[1]]);
            let _ = tree.dispatch(root, phase.at(PointerId::Mouse, point), Default::default());
        }
        let _ = tree.dispatch(
            root,
            PointerPhase::Up(button).at(PointerId::Mouse, to),
            Default::default(),
        );
        let selection = tree.document_selection(root).unwrap();
        assert_eq!(selection.anchor(), anchor);
        assert_eq!(selection.focus(), focus);
        assert_eq!(selection.ordered_endpoints(&tree), Some((start, end)));
        assert!(!selection.is_collapsed());
        for (id, range) in [(first, 1..4), (rich, 0..4), (last, 0..2)] {
            assert_eq!(tree.document_selected_byte_range(id), Some(range));
            assert!(tree.dirty_flags(id).contains(DirtyFlags::PAINT));
        }
        let expected = Some("BCD\nEFGH\nIJ");
        assert_eq!(tree.copy_document_selection(root), expected);
        assert_eq!(tree.copy_selection(root), expected);
        let request = document_key(&mut tree, root, "c").clipboard.unwrap();
        assert_eq!(tree.clipboard_text(request), expected);
        let mut list = DrawList::new();
        extract_draw_list(
            &tree,
            root,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut list,
        );
        let marks: Vec<_> = list
            .commands()
            .iter()
            .filter_map(|cmd| match cmd {
                DrawCmd::SdfQuad { bounds, fill, .. } if fill.a == 0.25 => Some(*bounds),
                _ => None,
            })
            .collect();
        assert_eq!(marks.len(), 3);
        for (mark, (node, lo, hi)) in marks
            .iter()
            .zip([(first, 1, 4), (rich, 0, 4), (last, 0, 2)])
        {
            let rect = tree
                .bounds_for_range_utf16(node, Utf16Range::new(lo, hi), &mut cache)
                .unwrap();
            assert!((mark.width - rect.width).abs() < 1.0);
        }
        let clear = if reverse { [280.0, 150.0] } else { via };
        click(&mut tree, root, clear);
        assert_eq!(tree.copy_selection(root), None);
        assert_eq!(tree.clipboard_text(request), None);
        assert_eq!(tree.document_selection(root), None);
        assert!(!has_mark(&tree, root, &mut cache, 0.25));
    }
}

#[test]
fn window_focus_repaints_every_document_leaf_and_fixed_edits_retire_the_span() {
    use fret_core::DirtyFlags;
    let (mut tree, root, [first, middle, last]) = document();
    tree.node_mut(last)
        .unwrap()
        .edit_style(|s| {
            s.overflow_x = Overflow::Hidden;
            s.overflow_y = Overflow::Hidden;
        })
        .unwrap();
    // The first leaf owns the keyboard seat outside this extraction root.
    // Blurring the owner itself would retire the document selection.
    let panel = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.flex_direction = fret_core::layout::FlexDirection::Column;
                s.width = Length::Px(240.);
                s.height = Length::Px(100.);
            }),
        )
        .unwrap();
    for id in [middle, last] {
        tree.append_child(panel, id).unwrap();
    }
    tree.node_mut(last)
        .unwrap()
        .set_text_style(Some(
            fret_core::text::TextStyle::default().with(|s| s.wrap = false),
        ))
        .unwrap();
    let mut text = view(&mut tree);
    assert!(tree.set_focus_in(root, first));
    assert!(document_key(&mut tree, root, "a").consumed);
    let mut paint = PaintCache::new();
    let mut list = DrawList::new();
    for active in [true, false, true] {
        tree.clear_dirty();
        if tree.window_has_focus(panel) != active {
            let _ = tree.dispatch(panel, InputEvent::WindowFocus(active), Default::default());
            for id in [middle, last] {
                assert!(tree.dirty_flags(id).contains(DirtyFlags::PAINT));
            }
        }
        assert_eq!(tree.focused(), Some(first));
        assert!(tree.document_selection(root).is_some());
        extract_draw_list(&tree, panel, &mut text, &mut paint, 1., &mut list);
        let alpha = if active { 0.25 } else { 0.12 };
        assert_eq!(
            list.commands()
                .iter()
                .filter(|cmd| matches!(cmd, DrawCmd::SdfQuad {fill, ..} if fill.a == alpha))
                .count(),
            2,
            "window active = {active}"
        );
    }
    assert!(tree.document_selection(root).is_some());
    tree.set_text_decorative_fixed(last, "X").unwrap();
    assert!(tree.document_selection(root).is_none());
    assert!(tree.document_selected_byte_range(middle).is_none());
}

#[test]
fn document_selection_tracks_insertions_and_reorders_between_endpoints() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    assert!(tree.set_text_selection_scope(root, true));
    let a = document_leaf(&mut tree, root, NodeKind::Text("A".into()));
    let parent = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let c = document_leaf(&mut tree, root, NodeKind::Text("C".into()));
    assert!(tree.set_focus_in(root, a));
    assert!(document_key(&mut tree, root, "a").consumed);
    assert_eq!(tree.copy_document_selection(root), Some("A\nC"));
    let request = document_key(&mut tree, root, "c").clipboard.unwrap();

    let b = document_leaf(&mut tree, parent, NodeKind::Text("B".into()));
    assert_eq!(tree.clipboard_text(request), None);
    assert_eq!(tree.copy_document_selection(root), Some("A\nB\nC"));
    for leaf in [a, b, c] {
        assert_eq!(tree.document_selected_byte_range(leaf), Some(0..1));
    }
    tree.reorder_children(root, &[a, c, parent]).unwrap();
    assert_eq!(tree.document_selected_byte_range(b), None);
    assert_eq!(tree.copy_document_selection(root), Some("A\nC"));
    tree.reorder_children(root, &[a, parent, c]).unwrap();
    assert_eq!(tree.document_selected_byte_range(b), Some(0..1));
    assert_eq!(tree.copy_document_selection(root), Some("A\nB\nC"));
}

fn document_drag(tree: &mut UiTree, root: NodeId, from: [f32; 2], to: [f32; 2], clicks: u8) {
    for _ in 1..clicks {
        click(tree, root, from);
        let _ = tree.tick_caret(0.2);
    }
    let button = PointerButton::Primary;
    for (phase, point) in [
        (PointerPhase::Down(button), from),
        (PointerPhase::Move([to[0] - from[0], to[1] - from[1]]), to),
        (PointerPhase::Up(button), to),
    ] {
        let _ = tree.dispatch(root, phase.at(PointerId::Mouse, point), Default::default());
    }
}

#[test]
fn document_double_and_triple_click_drags_include_both_units_in_either_direction() {
    use fret_core::DocumentTextPoint;

    for (clicks, low, high, expected) in [
        (2, 4, 4, "blue\nEFGH\ngold"),
        (3, 0, 8, "red blue\nEFGH\ngold sky"),
    ] {
        for backwards in [true, false] {
            let (mut tree, root, [first, _, last]) = document();
            tree.set_text_authoritative(first, "red blue").unwrap();
            tree.set_text_authoritative(last, "gold sky").unwrap();
            let mut cache = view(&mut tree);
            let a = at(&tree, first, 6, &mut cache);
            let b = at(&tree, last, 2, &mut cache);
            let (from, to) = if backwards { (b, a) } else { (a, b) };
            document_drag(&mut tree, root, from, to, clicks);
            let selection = tree.document_selection(root).unwrap();
            let start = DocumentTextPoint::new(first, low);
            let end = DocumentTextPoint::new(last, high);
            assert_eq!(selection.anchor(), if backwards { end } else { start });
            assert_eq!(selection.focus(), if backwards { start } else { end });
            assert_eq!(tree.copy_document_selection(root), Some(expected));
        }
    }
}

#[test]
fn document_navigation_collapses_to_an_endpoint_and_shift_continues_there() {
    use NavDirection::{Left, Right, Up};
    use fret_core::{KeyCode, KeyStroke, NavDirection, ShortcutPlatform};

    let plain = Modifiers::default();
    let shift = Modifiers {
        shift: true,
        ..plain
    };
    let word = if ShortcutPlatform::default() == ShortcutPlatform::MacOs {
        Modifiers { alt: true, ..plain }
    } else {
        Modifiers {
            ctrl: true,
            ..plain
        }
    };
    for (key, modifiers, collapse_left) in [
        (KeyCode::Arrow(Left), plain, Some(true)),
        (KeyCode::Arrow(Right), plain, Some(false)),
        (KeyCode::Home, plain, Some(true)),
        (KeyCode::End, plain, Some(false)),
        (KeyCode::Arrow(Left), word, Some(true)),
        (KeyCode::Arrow(Right), word, Some(false)),
        (KeyCode::Arrow(Up), shift, None),
    ] {
        for backwards in [true, false] {
            let (mut tree, root, [first, _, last]) = document();
            let mut cache = view(&mut tree);
            let a = at(&tree, first, 1, &mut cache);
            let b = at(&tree, last, 2, &mut cache);
            let (from, to) = if backwards { (b, a) } else { (a, b) };
            document_drag(&mut tree, root, from, to, 1);
            assert_eq!(tree.copy_document_selection(root), Some("BCD\nEFGH\nIJ"));
            let press = |tree: &mut UiTree, key, modifiers| {
                let stroke = KeyStroke::logical(key, modifiers);
                assert!(
                    tree.dispatch(
                        root,
                        InputEvent::KeyDown {
                            stroke,
                            repeat: false
                        },
                        Default::default()
                    )
                    .consumed
                );
            };
            press(&mut tree, key.clone(), modifiers);
            let (leaf, offset, direction, expected) = if collapse_left.unwrap_or(backwards) {
                (first, 1, Right, "B")
            } else {
                (last, 2, Left, "J")
            };
            assert_eq!(tree.focused(), Some(leaf));
            assert_eq!(tree.document_selection(root), None);
            assert_eq!(
                tree.selected_range_utf16(leaf),
                Some(Utf16Range::new(offset, offset))
            );
            press(&mut tree, KeyCode::Arrow(direction), shift);
            assert_eq!(tree.copy_document_selection(root), Some(expected));
        }
    }
}

#[test]
fn document_drag_back_to_the_starting_leaf_retires_the_previous_span() {
    let (mut tree, root, [first, middle, last]) = document();
    let mut cache = view(&mut tree);
    let start = at(&tree, first, 1, &mut cache);
    let far = at(&tree, last, 2, &mut cache);
    let back = at(&tree, first, 3, &mut cache);
    let button = PointerButton::Primary;
    let drag = |tree: &mut UiTree, from: [f32; 2], to: [f32; 2]| {
        let phase = PointerPhase::Move([to[0] - from[0], to[1] - from[1]]);
        let _ = tree.dispatch(root, phase.at(PointerId::Mouse, to), Default::default());
    };
    let _ = tree.dispatch(
        root,
        PointerPhase::Down(button).at(PointerId::Mouse, start),
        Default::default(),
    );
    drag(&mut tree, start, far);
    let request = document_key(&mut tree, root, "c").clipboard.unwrap();
    assert_eq!(tree.clipboard_text(request), Some("BCD\nEFGH\nIJ"));
    tree.clear_dirty();
    drag(&mut tree, far, back);
    assert_eq!(tree.clipboard_text(request), None);
    assert_eq!(tree.copy_document_selection(root), Some("BC"));
    for node in [middle, last] {
        assert_eq!(tree.document_selected_byte_range(node), None);
        assert!(
            tree.dirty_flags(node)
                .contains(fret_core::DirtyFlags::PAINT)
        );
    }
    drag(&mut tree, back, start);
    let _ = tree.dispatch(
        root,
        PointerPhase::Up(button).at(PointerId::Mouse, start),
        Default::default(),
    );
    assert_eq!(tree.copy_selection(root), None);
    assert_eq!(tree.document_selection(root), None);
}

#[test]
fn document_select_all_filters_private_hidden_and_input_branches_in_tree_order() {
    use fret_core::{
        ShortcutPlatform,
        layout::Display,
        semantics::{SemanticsFlags, SemanticsNode},
    };

    for platform in [ShortcutPlatform::Control, ShortcutPlatform::MacOs] {
        let (mut tree, root, [first, rich, last]) = document();
        tree.set_shortcut_platform(platform);
        let secret = document_leaf(&mut tree, root, NodeKind::Text("private".into()));
        let private_child = document_leaf(&mut tree, secret, NodeKind::Text("nested".into()));
        tree.node_mut(secret)
            .unwrap()
            .set_semantics(Some(SemanticsNode::default().with(|node| {
                node.flags = SemanticsFlags::SECRET;
            })))
            .unwrap();
        let hidden = document_leaf(&mut tree, root, NodeKind::Text("hidden".into()));
        tree.node_mut(hidden)
            .unwrap()
            .edit_style(|style| style.display = Display::None)
            .unwrap();
        let field = document_leaf(&mut tree, root, NodeKind::Text("editable".into()));
        tree.set_text_input(field, Some(TextEditConfig::default()));
        let field_child = document_leaf(&mut tree, field, NodeKind::Text("nested editor".into()));
        let group = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let nested = document_leaf(&mut tree, group, NodeKind::Text("e\u{301}字".into()));
        tree.reorder_children(root, &[secret, last, hidden, group, rich, field, first])
            .unwrap();
        assert!(tree.set_focus_in(root, rich));
        assert!(document_key(&mut tree, root, "a").consumed);
        let selection = tree.document_selection(root).unwrap();
        assert_eq!(selection.anchor().node(), last);
        assert_eq!(selection.focus().node(), first);
        assert_eq!(
            tree.document_selected_byte_range(nested),
            Some(0.."e\u{301}字".len())
        );
        for skipped in [secret, private_child, hidden, field, field_child] {
            assert_eq!(tree.document_selected_byte_range(skipped), None);
        }
        let copy = document_key(&mut tree, root, "c").clipboard.unwrap();
        assert_eq!(
            tree.clipboard_text(copy),
            Some("IJKL\ne\u{301}字\nEFGH\nABCD")
        );
        tree.node_mut(group)
            .unwrap()
            .set_semantics(Some(SemanticsNode::default().with(|node| {
                node.flags = SemanticsFlags::SECRET;
            })))
            .unwrap();
        assert_eq!(tree.clipboard_text(copy), None);
        assert_eq!(tree.copy_selection(root), None);
        assert!(document_key(&mut tree, root, "a").consumed);
        assert_eq!(tree.copy_selection(root), Some("IJKL\nEFGH\nABCD"));
    }
}

#[test]
fn document_selection_retires_on_hide_recycle_remove_and_scope_disable() {
    let (mut tree, root, [first, middle, last]) = document();
    assert!(tree.set_focus_in(root, first));
    assert!(document_key(&mut tree, root, "a").consumed);
    tree.set_control_hidden(middle, true);
    assert_eq!(tree.copy_selection(root), None);
    tree.set_control_hidden(middle, false);
    assert!(document_key(&mut tree, root, "a").consumed);
    let old = tree.document_selection(root).unwrap();
    tree.retire_occupant(last).unwrap();
    assert_eq!(old.ordered_endpoints(&tree), None);
    assert_eq!(tree.document_selected_byte_range(first), None);
    assert!(document_key(&mut tree, root, "a").consumed);
    assert!(tree.remove_subtree(middle));
    let replacement = document_leaf(&mut tree, root, NodeKind::Text("replacement".into()));
    assert_eq!(tree.document_selected_byte_range(replacement), None);
    assert_eq!(tree.copy_selection(root), None);
    assert!(document_key(&mut tree, root, "a").consumed);
    assert!(tree.set_text_selection_scope(root, false));
    assert_eq!(tree.copy_selection(root), None);
    assert!(tree.set_text_selection_scope(root, true));
    assert!(tree.remove_subtree(root));
    assert!(!tree.is_text_selection_scope(root));
    assert!(!tree.set_text_selection_scope(root, true));
    assert_eq!(tree.copy_document_selection(root), None);
}

#[test]
fn document_shift_arrow_crosses_a_separator_and_returns_to_the_anchor() {
    use fret_core::{KeyCode, KeyStroke, NavDirection};

    let (mut tree, root, [first, _, _]) = document();
    assert!(tree.set_focus_in(root, first));
    assert!(tree.set_text_selection_utf16(first, [4; 2]));
    for (direction, expected) in [
        (NavDirection::Right, Some("\n")),
        (NavDirection::Right, Some("\nE")),
        (NavDirection::Left, Some("\n")),
        (NavDirection::Left, None),
    ] {
        let stroke = KeyStroke::logical(
            KeyCode::Arrow(direction),
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        assert!(
            tree.dispatch(
                root,
                InputEvent::KeyDown {
                    stroke,
                    repeat: false
                },
                Default::default()
            )
            .consumed
        );
        assert_eq!(tree.copy_selection(root), expected);
    }
}

#[test]
fn document_selection_with_one_rich_leaf_preserves_utf8_boundaries() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    assert!(tree.set_text_selection_scope(root, true));
    let leaf = document_leaf(
        &mut tree,
        root,
        NodeKind::RichText(Arc::new(RichText {
            text: "a😀e\u{301}z".into(),
            ..Default::default()
        })),
    );
    assert!(tree.set_focus_in(root, leaf));
    assert!(document_key(&mut tree, root, "a").consumed);
    assert_eq!(tree.copy_document_selection(root), Some("a😀e\u{301}z"));
    assert!(tree.set_text_selection_utf16(leaf, [5, 1]));
    assert_eq!(tree.copy_document_selection(root), Some("😀e\u{301}"));
    assert_eq!(tree.document_selected_byte_range(leaf), Some(1..8));
}

#[test]
fn rich_prose_can_drag_and_copy_selection_without_entering_an_edit_session() {
    let mut tree = UiTree::new();
    let source = Arc::new(RichText {
        text: "rich prose".into(),
        ..Default::default()
    });
    let root = tree.spawn(
        NodeKind::RichText(source.clone()),
        NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::Click),
    );
    tree.set_text_selectable(root, true);
    let mut text = view(&mut tree);
    let start = at(&tree, root, 0, &mut text);
    let end = at(&tree, root, 4, &mut text);
    for (phase, point) in [
        (PointerPhase::Down(PointerButton::Primary), start),
        (PointerPhase::Move([end[0] - start[0], 0.0]), end),
        (PointerPhase::Up(PointerButton::Primary), end),
    ] {
        let _ = tree.dispatch(root, phase.at(PointerId::Mouse, point), Default::default());
    }
    assert_eq!(tree.focused(), Some(root));
    assert_eq!(tree.copy_selection(root), Some("rich"));
    assert!(!tree.paste_text(root, "replacement", ChangeSource::Keyboard));
    assert!(tree.cut_selection(root, ChangeSource::Keyboard).is_none());
    assert!(
        !tree
            .dispatch(root, InputEvent::TextCommit("z".into()), Default::default())
            .consumed
    );
    tree.set_text_editing(root, true);
    assert!(!tree.is_text_editing(root));
    assert_eq!(tree.kind(root), Some(&NodeKind::RichText(source)));
}

fn has_mark(tree: &UiTree, root: NodeId, text: &mut TextLayoutCache, alpha: f32) -> bool {
    let mut list = DrawList::new();
    extract_draw_list(tree, root, text, &mut PaintCache::new(), 1.0, &mut list);
    list.commands()
        .iter()
        .any(|cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if fill.a == alpha))
}

#[test]
fn focus_selection_applies_on_first_click_and_can_remain_painted_after_blur() {
    let defaults = TextEditConfig::default();
    assert!(!defaults.select_all_on_focus);
    assert!(defaults.deselect_on_focus_loss);
    assert_eq!(defaults.max_length, None);
    assert!(!defaults.middle_mouse_paste);
    assert_eq!(defaults.caret_blink_interval_ms, Some(530));
    for deselect in [true, false] {
        let mut tree = UiTree::new();
        let id = field(&mut tree, "ABC");
        tree.set_focus(None);
        tree.set_text_input(
            id,
            Some(defaults.with(|config| {
                config.select_all_on_focus = true;
                config.deselect_on_focus_loss = deselect;
            })),
        );
        let mut cache = view(&mut tree);
        let point = at(&tree, id, 1, &mut cache);
        click(&mut tree, id, point);
        assert_eq!(tree.copy_selection(id), Some("ABC"));
        assert!(has_mark(&tree, id, &mut cache, 0.25));
        tree.set_focus(None);
        assert_eq!(
            tree.selected_range_utf16(id),
            Some(Utf16Range::new(if deselect { 3 } else { 0 }, 3))
        );
        assert_eq!(has_mark(&tree, id, &mut cache, 0.12), !deselect);
        assert!(!has_mark(&tree, id, &mut cache, 1.0));
        assert!(tree.caret_redraw_after(id).is_none());
    }
}

#[test]
fn custom_caret_intervals_respect_solid_none_and_zero() {
    for interval in [None, Some(0), Some(125)] {
        let mut tree = UiTree::new();
        let id = field(&mut tree, "ABC");
        tree.set_text_input(
            id,
            Some(
                TextEditConfig::default().with(|config| config.caret_blink_interval_ms = interval),
            ),
        );
        let mut cache = view(&mut tree);
        assert!(has_mark(&tree, id, &mut cache, 1.0));
        let blinks = interval == Some(125);
        assert_eq!(tree.caret_redraw_after(id), blinks.then_some(0.125));
        let now = 1_000_000_000;
        let expected = if blinks {
            WakeDemand::OneShotDeadline {
                deadline_ns: now + 125_000_000,
            }
        } else {
            WakeDemand::Parked
        };
        assert_eq!(tree.surface_wake_demand(id, now).demand, expected);
        assert_eq!(tree.tick_caret(0.125), blinks);
        assert_eq!(has_mark(&tree, id, &mut cache, 1.0), !blinks);
    }
}

#[test]
fn middle_button_paste_requires_opt_in_and_the_same_editor() {
    let mut tree = UiTree::new();
    let id = field(&mut tree, "AB");
    let mut cache = view(&mut tree);
    let point = at(&tree, id, 1, &mut cache);
    let pointer = |tree: &mut UiTree, phase: PointerPhase| {
        tree.dispatch(id, phase.at(PointerId::Mouse, point), Default::default())
    };
    let down = PointerPhase::Down(PointerButton::Middle);
    let up = PointerPhase::Up(PointerButton::Middle);
    assert_eq!(pointer(&mut tree, down).primary_paste, None);
    let _ = pointer(&mut tree, up);
    tree.set_text_input(
        id,
        Some(TextEditConfig::default().with(|config| {
            config.middle_mouse_paste = true;
            config.max_length = Some(3);
        })),
    );
    cache.refresh_editor(&mut tree, id, id).unwrap();
    let request = pointer(&mut tree, down);
    assert!(request.consumed);
    assert_eq!(request.primary_paste, Some(id));
    assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(1, 1)));
    assert!(tree.paste_primary_selection(id, id, "😀X"));
    assert_eq!(tree.text_edit(id).unwrap().draft(), "A😀B");
    let _ = pointer(&mut tree, up);
    tree.set_focus(None);
    assert!(!tree.paste_primary_selection(id, id, "stale"));
}

#[test]
fn os_blur_keeps_the_session_and_paints_an_inactive_selection() {
    let mut tree = UiTree::new();
    let root = field(&mut tree, "before");
    tree.set_write_bindings(
        root,
        &[(
            "value".into(),
            WriteBinding {
                path: PathId(3),
                commit: CommitPolicy::Blur,
            },
        )],
    );
    assert!(tree.paste_text(root, " draft", ChangeSource::Keyboard));
    assert!(tree.set_text_selection_utf16(root, [7, 12]));
    let mut text = view(&mut tree);
    assert!(has_mark(&tree, root, &mut text, 0.25));
    let _ = tree.dispatch(root, InputEvent::WindowFocus(false), Default::default());
    assert!(!tree.window_has_focus(root));
    assert!(tree.is_text_editing(root));
    assert_eq!(tree.focused(), Some(root));
    assert_eq!(tree.copy_selection(root), Some("draft"));
    assert!(tree.ime_query(root, &mut text).is_none());
    assert!(tree.pending_actions().is_empty());
    assert!(has_mark(&tree, root, &mut text, 0.12));
    assert!(!has_mark(&tree, root, &mut text, 0.25));
    let _ = tree.dispatch(root, InputEvent::WindowFocus(true), Default::default());
    assert!(tree.window_has_focus(root));
    assert_eq!(tree.copy_selection(root), Some("draft"));
    assert!(has_mark(&tree, root, &mut text, 0.25));
    assert!(tree.ime_query(root, &mut text).is_some());
}

#[test]
fn virtual_caret_clock_blinks_resets_on_edits_and_respects_reduced_motion() {
    let mut tree = UiTree::new();
    let root = field(&mut tree, "a");
    let mut text = view(&mut tree);
    assert!(has_mark(&tree, root, &mut text, 1.0));
    assert!(tree.caret_redraw_after(root).is_some());
    assert!(!tree.tick_caret(0.3));
    assert!(tree.tick_caret(0.25));
    assert!(!has_mark(&tree, root, &mut text, 1.0));
    assert!(
        tree.dispatch(root, InputEvent::TextCommit("b".into()), Default::default())
            .consumed
    );
    assert!(has_mark(&tree, root, &mut text, 1.0));
    assert!(tree.tick_caret(0.55));
    tree.set_reduced_motion(true);
    assert!(tree.caret_redraw_after(root).is_none());
    assert!(!tree.tick_caret(80.0));
    assert!(has_mark(&tree, root, &mut text, 1.0));
    let _ = tree.dispatch(root, InputEvent::WindowFocus(false), Default::default());
    assert!(!has_mark(&tree, root, &mut text, 1.0));
}

#[test]
fn disabled_background_and_non_primary_presses_break_double_click_sequences() {
    use fret_core::PointerFilter;
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| s.pointer_filter = PointerFilter::IgnoreSelf),
    );
    let row = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let disabled = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.set_pseudo_state(disabled, PseudoState::DISABLED, true);
    tree.node_mut(row)
        .and_then(|mut node| node.set_bounds(Rect::new(0.0, 0.0, 20.0, 20.0)))
        .unwrap();
    tree.node_mut(disabled)
        .and_then(|mut node| node.set_bounds(Rect::new(21.0, 0.0, 20.0, 20.0)))
        .unwrap();
    tree.set_event_actions(row, &[(EventKind::DoubleClick, ActionId(6))]);
    for (button, point, shift) in [
        (PointerButton::Primary, [22.0, 5.0], false),
        (PointerButton::Primary, [20.5, 5.0], false),
        (PointerButton::Secondary, [19.0, 5.0], false),
        (PointerButton::Middle, [19.0, 5.0], false),
        (PointerButton::Primary, [19.0, 5.0], true),
    ] {
        let _ = tree.tick_caret(1.0);
        click(&mut tree, root, [19.0, 5.0]);
        tree.set_input_modifiers(Modifiers {
            shift,
            ..Default::default()
        });
        for phase in [PointerPhase::Down(button), PointerPhase::Up(button)] {
            let _ = tree.dispatch(root, phase.at(PointerId::Mouse, point), Default::default());
        }
        tree.set_input_modifiers(Modifiers::default());
        click(&mut tree, root, [19.0, 5.0]);
        assert!(
            tree.drain_actions().collect::<Vec<_>>().is_empty(),
            "{button:?}, {point:?}, {shift}"
        );
    }
    click(&mut tree, root, [19.0, 5.0]);
    assert!(matches!(
        tree.pending_actions(),
        [UiAction::Trigger {
            action: ActionId(6),
            ..
        }]
    ));
}

#[test]
fn selectable_text_clicks_before_paint_and_leaves_global_navigation_available() {
    use fret_core::{
        ActiveInputDevice, KeyCode, KeyStroke, NavDirection, SeatId,
        input::{KeyBinding, KeyChord},
        layout::{FlexDirection, Overflow},
    };
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(160.0);
            s.height = Length::Px(50.0);
            s.overflow_y = Overflow::Scroll;
            s.flex_direction = FlexDirection::Column;
        }),
    );
    let id = tree
        .spawn_child(
            root,
            NodeKind::Text("Read this".into()),
            NodeStyle::default().with(|s| {
                s.focus_mode = fret_core::FocusMode::Click;
                s.height = Length::Px(25.0);
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let next = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.height = Length::Px(120.0);
                s.flex_shrink = 0.0;
                s.focus_mode = fret_core::FocusMode::All;
            }),
        )
        .unwrap();
    tree.set_click_action(root, Some(ActionId(7)));
    let command = KeyStroke::logical(KeyCode::Character("k".into()), Modifiers::default());
    tree.keymap_mut().bind(KeyBinding {
        when: None,
        args: None,
        chord: KeyChord::single(command.clone()),
        context: None,
        action: ActionId(9),
        layer: 0,
        allow_in_text_input: false,
        repeat: false,
        route: Default::default(),
    });
    let mut text = view(&mut tree);
    tree.clear_dirty();
    tree.set_text_selectable(id, true);
    tree.layout(LayoutPass::new(ViewportMetrics::new([340.0, 200.0])).with_text(&mut text, 1.0));
    tree.set_input_modifiers(Modifiers {
        shift: true,
        ..Default::default()
    });
    click(&mut tree, root, [16.0, 9.0]);
    assert_eq!(tree.focused(), Some(id));
    assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(1, 1)));
    assert!(
        tree.pending_actions().is_empty(),
        "selection owns the pointer activation"
    );
    assert!(
        tree.dispatch(
            root,
            InputEvent::KeyDown {
                stroke: command,
                repeat: false
            },
            Default::default()
        )
        .consumed
    );
    assert!(matches!(
        tree.drain_actions().collect::<Vec<_>>().as_slice(),
        [UiAction::Trigger {
            action: ActionId(9),
            ..
        }]
    ));
    assert!(
        tree.dispatch(
            root,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::PageDown, Modifiers::default()),
                repeat: false
            },
            Default::default()
        )
        .consumed
    );
    assert!(tree.scroll_offset(root)[1] > 0.0);
    assert!(tree.set_scroll_offset(root, [0.0; 2]));
    assert!(tree.set_text_selection_utf16(id, [0, 4]));
    assert!(
        tree.dispatch(
            root,
            InputEvent::Navigate {
                direction: NavDirection::Down,
                device: ActiveInputDevice::Gamepad,
                seat: SeatId::PRIMARY
            },
            Default::default()
        )
        .consumed
    );
    assert_eq!(tree.focused(), Some(next));
    let selection = tree.selected_range_utf16(id).unwrap();
    assert_eq!(selection.start, selection.end);
}

#[test]
fn shift_home_and_end_extend_text_before_scrolling_the_ancestor() {
    use fret_core::{KeyCode, KeyStroke, layout::Overflow};

    for editing in [false, true] {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(160.0);
                style.height = Length::Px(40.0);
                style.overflow_x = Overflow::Scroll;
            }),
        );
        let prose = tree
            .spawn_child(
                root,
                NodeKind::Text("Read this".into()),
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(260.0);
                    style.flex_shrink = 0.0;
                    style.focus_mode = if editing {
                        fret_core::FocusMode::All
                    } else {
                        fret_core::FocusMode::Click
                    };
                }),
            )
            .unwrap();
        if editing {
            tree.set_text_input(prose, Some(TextEditConfig::default()));
        } else {
            tree.set_text_selectable(prose, true);
        }
        let _text = view(&mut tree);
        assert!(tree.set_focus_in(root, prose));
        assert_eq!(tree.is_text_editing(prose), editing);
        assert!(tree.set_scroll_offset(root, [32.0, 0.0]));
        let press = |tree: &mut UiTree, key, shift| {
            assert!(
                tree.dispatch(
                    root,
                    InputEvent::KeyDown {
                        stroke: KeyStroke::logical(
                            key,
                            Modifiers {
                                shift,
                                ..Default::default()
                            },
                        ),
                        repeat: false,
                    },
                    Default::default()
                )
                .consumed
            );
        };
        for (key, selection) in [(KeyCode::Home, "Read"), (KeyCode::End, " this")] {
            assert!(tree.set_text_selection_utf16(prose, [4; 2]));
            press(&mut tree, key, true);
            assert_eq!(tree.copy_selection(root), Some(selection));
            assert_eq!(tree.scroll_offset(root), [32.0, 0.0]);
        }
        if !editing {
            press(&mut tree, KeyCode::Home, false);
            assert_eq!(tree.scroll_offset(root), [0.0; 2]);
            assert_eq!(tree.copy_selection(root), Some(" this"));
        }
    }
}

#[test]
fn caret_blink_requires_a_readable_focused_target() {
    use fret_core::{NodeKind, NodeStyle, PseudoState};
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let input = field(&mut tree, "abc");
    tree.append_child(root, input).unwrap();
    assert!(tree.set_focus_in(root, input));
    assert!(tree.caret_redraw_after(root).is_some());
    tree.set_pseudo_state(root, PseudoState::DISABLED, true);
    assert_eq!(tree.caret_redraw_after(root), None);
    assert!(!tree.tick_caret(0.55));
}

#[test]
fn visual_arrow_skips_an_internal_caret_in_a_styled_grapheme() {
    use fret_core::{KeyCode, KeyStroke, NavDirection, text::TextSpan};
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::RichText(Arc::new(RichText {
            text: "e\u{301}Z".into(),
            spans: vec![TextSpan {
                range: 1..3,
                size: Some(30.0),
                color: None,
                weight: None,
                underline: false,
                ..Default::default()
            }],
            ..Default::default()
        })),
        NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::Click),
    );
    tree.set_text_selectable(root, true);
    assert!(tree.set_focus_in(root, root));
    assert!(tree.set_text_selection_utf16(root, [0; 2]));
    let _text = view(&mut tree);
    let move_right = InputEvent::KeyDown {
        stroke: KeyStroke::logical(
            KeyCode::Arrow(NavDirection::Right),
            Modifiers {
                shift: true,
                ..Default::default()
            },
        ),
        repeat: false,
    };
    assert!(tree.dispatch(root, move_right, Default::default()).consumed);
    assert_eq!(tree.copy_selection(root), Some("e\u{301}"));
}

#[test]
fn readonly_shift_click_preserves_keyboard_selection_anchor() {
    use fret_core::{KeyCode, KeyStroke, NavDirection, PseudoState};

    let mut tree = UiTree::new();
    let input = field(&mut tree, "hello world");
    tree.set_pseudo_state(input, PseudoState::READ_ONLY, true);
    let _text = view(&mut tree);
    assert!(tree.set_focus_in(input, input));
    assert!(!tree.is_text_editing(input));

    // Establish keyboard selection from byte 0 via Home + Shift+Right.
    let home = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Home, Modifiers::default()),
        repeat: false,
    };
    assert!(tree.dispatch(input, home, Default::default()).consumed);
    let shift_right = InputEvent::KeyDown {
        stroke: KeyStroke::logical(
            KeyCode::Arrow(NavDirection::Right),
            Modifiers {
                shift: true,
                ..Default::default()
            },
        ),
        repeat: false,
    };
    assert!(
        tree.dispatch(input, shift_right, Default::default())
            .consumed
    );
    assert_eq!(tree.copy_selection(input), Some("h"));

    // Shift+Click near the end of the text must extend from the keyboard anchor (0), not collapse!
    let _ = tree.dispatch(
        input,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::Modifier,
                Modifiers {
                    shift: true,
                    ..Default::default()
                },
            ),
            repeat: false,
        },
        Default::default(),
    );
    let end_point = [190.0, 14.0];
    let _ = tree.dispatch(
        input,
        InputEvent::PointerDown {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            point: end_point,
        },
        Default::default(),
    );
    let _ = tree.dispatch(
        input,
        InputEvent::PointerUp {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            point: end_point,
        },
        Default::default(),
    );
    assert_eq!(tree.copy_selection(input), Some("hello world"));
}

#[test]
fn optical_scope_changes_keep_document_selection_and_copy() {
    use fret_core::semantics::{ControlSemantics, SemanticsNode, SemanticsRole};
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    assert!(tree.set_text_selection_scope(root, true));
    let row = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let first = document_leaf(&mut tree, row, NodeKind::Text("Alpha".into()));
    document_leaf(&mut tree, row, NodeKind::Text("Beta".into()));
    let mut cache = view(&mut tree);
    assert!(tree.set_focus_in(root, first));
    assert!(document_key(&mut tree, root, "a").consumed);
    let selection = tree.document_selection(root).unwrap();
    for role in [SemanticsRole::Button, SemanticsRole::Group] {
        tree.node_mut(row)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(role)))
            .unwrap();
        for control in [None, Some(SemanticsRole::Tab), None] {
            tree.set_control_semantics(
                row,
                control.map(|role| ControlSemantics {
                    role,
                    ..Default::default()
                }),
            );
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([340.0, 200.0])).with_text(&mut cache, 1.0),
            );
            assert_eq!(tree.document_selection(root), Some(selection));
            assert_eq!(tree.copy_document_selection(root), Some("Alpha\nBeta"));
        }
    }
}
