use super::{Projection, ROOT, box_node, replay, request};
use crate::fixtures::{IgnoreChanges, node};
use accesskit_consumer::Tree;
use fret_a11y::ActionResult;
use fret_a11y::accesskit::{
    Action, ActionData, ActionRequest, Affine, Point, Role, ScrollHint, ScrollUnit, TreeId,
};
use fret_core::behaviors::{Layer, LayerKind};
use fret_core::input::CaptureRequest;
use fret_core::layout::{
    Display, LayoutDirection, LayoutPass, Length, Overflow, Position, ViewportMetrics,
};
use fret_core::semantics::{A11yChange, SemanticsFlags as F, SemanticsNode, SemanticsRole as R};
use fret_core::text::TextLayoutCache;
use fret_core::{ActionId, EventKind, InputEvent, NodeKind, NodeStyle, UiAction, UiTree};
use fret_render::Rect;

#[test]
fn incremental_consumer_retires_nodes_and_reaches_focus_after_a_removal_storm() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let removed = box_node(&mut tree, Some(root));
    let survivors = box_node(&mut tree, Some(root));
    let focusable = NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::All);
    let old_focus = tree
        .spawn_child(removed, NodeKind::Box, focusable.clone())
        .unwrap();
    let focus_after_storm = tree
        .spawn_child(survivors, NodeKind::Box, focusable)
        .unwrap();
    let mut storm = vec![old_focus];
    storm.extend((0..65_536).map(|_| box_node(&mut tree, Some(removed))));
    let moved = box_node(&mut tree, Some(removed));
    assert!(tree.set_focus_in(root, old_focus));
    let mut projection = Projection::new(TreeId::ROOT);
    let mut consumer = Tree::new(projection.update(&mut tree, root), true);
    let retired: Vec<_> = storm.iter().map(|&id| projection.id(id)).collect();
    let mut stream = tree.subscribe_a11y();

    tree.append_child(survivors, moved).unwrap();
    tree.reorder_children(survivors, &[moved, focus_after_storm])
        .unwrap();
    let dirty: Vec<_> = stream.pull(&tree).unwrap().collect();
    for parent in [removed, survivors] {
        assert!(dirty.contains(&(parent, A11yChange::Full)));
    }
    let delta = projection.update(&mut tree, root);
    assert!(delta.tree.is_none());
    assert_eq!(
        node(&delta, projection.id(survivors)).children(),
        [moved, focus_after_storm].map(|id| projection.id(id))
    );
    replay(&mut consumer, delta);

    assert_eq!(tree.remove_children(removed), Ok(storm.len()));
    assert!(stream.pull(&tree).is_err());
    assert_eq!(tree.focused(), Some(focus_after_storm));
    let recovery = projection.update(&mut tree, root);
    assert!(recovery.tree.is_none());
    assert_eq!(recovery.focus, projection.id(focus_after_storm));
    replay(&mut consumer, recovery);
    let lookup = |id| consumer.state().node_by_tree_local_id(id, TreeId::ROOT);
    assert!(retired.into_iter().all(|id| lookup(id).is_none()));
    assert!(
        lookup(projection.id(removed))
            .unwrap()
            .children()
            .next()
            .is_none()
    );
    assert_eq!(
        lookup(projection.id(moved))
            .unwrap()
            .parent()
            .unwrap()
            .locate()
            .0,
        projection.id(survivors)
    );
    assert_eq!(
        consumer.state().focus().unwrap().locate().0,
        projection.id(focus_after_storm)
    );
    assert!(projection.updates(&mut tree, root).is_empty());
}

#[test]
fn sticky_offsets_reach_the_accesskit_consumer_on_scroll_without_layout() {
    let mut tree = UiTree::new();
    let fixed = |height| {
        NodeStyle::default().with(|style| {
            style.width = Length::Px(100.0);
            style.height = Length::Px(height);
            style.flex_shrink = 0.0;
        })
    };
    let root = tree.spawn(
        NodeKind::Box,
        fixed(60.0).with(|style| {
            style.overflow_y = Overflow::Scroll;
            style.flex_direction = fret_core::layout::FlexDirection::Column;
        }),
    );
    tree.spawn_child(root, NodeKind::Box, fixed(25.0)).unwrap();
    let header = tree
        .spawn_child(
            root,
            NodeKind::Box,
            fixed(20.0).with(|style| {
                style.position = Position::Sticky;
                style.inset.top = Length::Px(3.0);
            }),
        )
        .unwrap();
    tree.node_mut(header)
        .unwrap()
        .set_semantics(Some(SemanticsNode::new(R::Button)))
        .unwrap();
    let content = tree.spawn_child(root, NodeKind::Box, fixed(200.0)).unwrap();
    let pass = || LayoutPass::new(ViewportMetrics::new([100.0, 60.0]));
    tree.layout(pass());
    let mut projection = Projection::new(TreeId::ROOT);
    projection.target.scale = 1.0;
    let mut consumer = Tree::new(projection.update(&mut tree, root), true);
    assert!(tree.set_scroll_offset(root, [0.0, 46.0]));
    assert!(!tree.needs_layout(&pass()));
    let delta = projection.update(&mut tree, root);
    assert!(
        delta
            .nodes
            .iter()
            .any(|(id, _)| *id == projection.id(header))
    );
    assert!(
        delta
            .nodes
            .iter()
            .all(|(id, _)| *id != projection.id(content))
    );
    consumer.update_and_process_changes(delta, &mut IgnoreChanges);
    let bounds = consumer
        .state()
        .node_by_tree_local_id(projection.id(header), TreeId::ROOT)
        .unwrap()
        .bounding_box()
        .unwrap();
    assert_eq!(
        tree.visual_bounds(header),
        Some(Rect::new(0.0, 3.0, 100.0, 20.0))
    );
    assert_eq!(
        (bounds.x0, bounds.y0, bounds.x1, bounds.y1),
        (0.0, 3.0, 100.0, 23.0)
    );
}

#[test]
fn recycled_row_revokes_consumer_actions_and_replaces_incremental_references() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let row = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.overflow_y = Overflow::Scroll),
        )
        .unwrap();
    let label = tree
        .spawn_child(row, NodeKind::Text("Name".into()), NodeStyle::default())
        .unwrap();
    let editor = tree
        .spawn_child(
            row,
            NodeKind::Text("same value".into()),
            NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::All),
        )
        .unwrap();
    let watcher = box_node(&mut tree, Some(root));
    let unrelated = box_node(&mut tree, Some(root));
    tree.set_text_input(editor, Some(Default::default()));
    assert!(tree.set_focus_in(root, editor));
    for (id, semantics) in [
        (row, SemanticsNode::new(R::Row)),
        (
            editor,
            SemanticsNode::new(R::TextInput).with(|sem| sem.labelled_by = Some(label)),
        ),
        (
            watcher,
            SemanticsNode::new(R::ComboBox).with(|sem| {
                sem.active_descendant = Some(editor);
                sem.described_by = Some(label);
                sem.controls = vec![row];
            }),
        ),
    ] {
        tree.node_mut(id)
            .unwrap()
            .set_semantics(Some(semantics))
            .unwrap();
    }
    let bind_actions = |tree: &mut UiTree, row_action, editor_action| {
        for (node, action) in [(row, row_action), (editor, editor_action)] {
            tree.set_event_actions(node, &[(EventKind::Click, ActionId(action))]);
        }
    };
    bind_actions(&mut tree, 1, 2);
    let mut projection = Projection::new(TreeId::ROOT);
    assert_eq!(
        projection.text.register_font_bytes(ttf_noto_sans::REGULAR),
        1
    );
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([300.0, 100.0])).with_text(&mut projection.text, 1.0),
    );
    let publish = |projection: &mut Projection, tree: &UiTree| {
        let mut updates = Vec::new();
        projection.bridge.update_if_active(
            tree,
            root,
            &mut projection.text,
            projection.target,
            |produce| updates.push(produce()),
        );
        let [update]: [_; 1] = updates.try_into().unwrap();
        update
    };
    let initial = publish(&mut projection, &tree);
    let [old_row, old_label, old_editor] = [row, label, editor].map(|id| projection.id(id));
    let old_scroll = node(&initial, old_row).children()[0];
    let old_content = node(&initial, old_scroll).children()[0];
    let old_selection = *node(&initial, old_editor).text_selection().unwrap();
    let mut consumer = Tree::new(initial, true);
    let stale = [old_row, old_editor].map(|id| request(&consumer, id, Action::Click));
    let reject_stale = |projection: &Projection, tree: &mut UiTree| {
        for action in &stale {
            assert_eq!(
                projection.bridge.action(tree, action.clone()),
                ActionResult::Ignored
            );
        }
        assert!(tree.pending_actions().is_empty());
    };

    tree.retire_occupant(row).unwrap();
    reject_stale(&projection, &mut tree);
    bind_actions(&mut tree, 3, 4);
    reject_stale(&projection, &mut tree);
    let delta = publish(&mut projection, &tree);
    let [new_row, new_label, new_editor] = [row, label, editor].map(|id| projection.id(id));
    assert!(delta.tree.is_none());
    assert_eq!(delta.focus, new_editor);
    assert!(
        !delta
            .nodes
            .iter()
            .any(|(id, _)| *id == projection.id(unrelated) || *id == ROOT)
    );
    consumer.update_and_process_changes(delta, &mut IgnoreChanges);
    let get = |id| consumer.state().node_by_tree_local_id(id, TreeId::ROOT);
    for old in [
        old_row,
        old_label,
        old_editor,
        old_scroll,
        old_content,
        old_selection.focus.node,
    ] {
        assert!(get(old).is_none());
    }
    assert_eq!(
        get(new_row).unwrap().parent().unwrap().locate().0,
        projection.id(root)
    );
    let editor_projection = get(new_editor).unwrap();
    assert_eq!(editor_projection.data().labelled_by(), [new_label]);
    assert_eq!(editor_projection.label().as_deref(), Some("Name"));
    let selection = editor_projection.data().text_selection().unwrap();
    assert_eq!(
        get(selection.focus.node).unwrap().data().value(),
        Some("same value")
    );
    assert_eq!(
        get(selection.focus.node)
            .unwrap()
            .parent()
            .unwrap()
            .locate()
            .0,
        new_editor
    );
    let watcher_node = get(projection.id(watcher)).unwrap();
    // Recycling the row retires the previous occupant's active-descendant reference while
    // structural relations update incrementally to the replacement IDs.
    assert_eq!(watcher_node.data().active_descendant(), None);
    assert_eq!(watcher_node.data().described_by(), [new_label]);
    assert_eq!(watcher_node.data().controls(), [new_row]);
    assert_eq!(consumer.state().focus().unwrap().locate().0, new_editor);

    // Rebinding active_descendant to the replacement occupant updates incrementally too.
    tree.node_mut(watcher)
        .unwrap()
        .set_semantics(Some(SemanticsNode::new(R::ComboBox).with(|sem| {
            sem.active_descendant = Some(editor);
            sem.described_by = Some(label);
            sem.controls = vec![row];
        })))
        .unwrap();
    let rebound_delta = publish(&mut projection, &tree);
    assert!(rebound_delta.tree.is_none());
    assert!(
        !rebound_delta
            .nodes
            .iter()
            .any(|(id, _)| *id == projection.id(unrelated) || *id == ROOT)
    );
    consumer.update_and_process_changes(rebound_delta, &mut IgnoreChanges);
    let get = |id| consumer.state().node_by_tree_local_id(id, TreeId::ROOT);
    assert_eq!(
        get(projection.id(watcher))
            .unwrap()
            .data()
            .active_descendant(),
        Some(new_editor)
    );

    reject_stale(&projection, &mut tree);
    let fresh = request(&consumer, new_editor, Action::Click);
    let ActionResult::Widget(action) = projection.bridge.action(&mut tree, fresh) else {
        panic!("expected the replacement editor's activation");
    };
    assert!(tree.activate_semantic(root, action.target()));
    assert!(
        matches!(tree.drain_actions().collect::<Vec<_>>().as_slice(),
            [UiAction::Trigger { source, action: ActionId(4), .. }] if *source == editor
        )
    );
    let stale_selection = ActionRequest {
        data: Some(ActionData::SetTextSelection(old_selection)),
        ..request(&consumer, new_editor, Action::SetTextSelection)
    };
    assert_eq!(
        projection.bridge.action(&mut tree, stale_selection),
        ActionResult::Ignored
    );
}

#[test]
fn lifecycle_transitions_keep_input_paint_and_accessibility_in_sync() {
    use fret_core::{
        PointerButton, PointerId, PseudoState,
        input::{PointerCapture, PointerPhase},
        paint::{PaintCache, extract_draw_list},
    };
    use fret_render::{Color, DrawCmd, DrawList};

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Transition {
        DisplayNone,
        SemanticHide,
        Disable,
        ReadOnly,
        Reparent,
        Remove,
        Blur,
        Modal,
    }
    use Transition::*;

    let marker = Color::from_linear(0.3, 0.5, 0.7, 1.0);
    let mouse = PointerId::Mouse;
    let point = [5.0, 5.0];
    let size = |style: &mut NodeStyle| {
        style.width = Length::Px(80.0);
        style.height = Length::Px(28.0);
    };
    for transition in [
        DisplayNone,
        SemanticHide,
        Disable,
        ReadOnly,
        Reparent,
        Remove,
        Blur,
        Modal,
    ] {
        let mut tree = UiTree::new();
        let root = box_node(&mut tree, None);
        let destination = box_node(&mut tree, None);
        let parent = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default().with(size))
            .unwrap();
        let editor = tree
            .spawn_child(
                parent,
                NodeKind::Text("start".into()),
                NodeStyle::default().with(|style| {
                    size(style);
                    style.focus_mode = fret_core::FocusMode::All;
                    style.background = marker;
                }),
            )
            .unwrap();
        tree.set_text_input(editor, Some(Default::default()));
        tree.set_text_selectable(editor, true);
        tree.set_event_actions(editor, &[(EventKind::PointerUp, ActionId(10))]);
        let mut projection = Projection::new(TreeId::ROOT);
        assert_eq!(
            projection.text.register_font_bytes(ttf_noto_sans::REGULAR),
            1
        );
        let layout = |tree: &mut UiTree, text: &mut TextLayoutCache| {
            tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 80.0])).with_text(text, 1.0));
        };
        layout(&mut tree, &mut projection.text);
        assert_eq!(tree.hit_test(root, point), Some(editor), "{transition:?}");
        let press = tree.dispatch(
            root,
            PointerPhase::Down(PointerButton::Primary).at(mouse, point),
            Default::default(),
        );
        assert!(press.consumed);
        assert_eq!(tree.focused(), Some(editor));
        assert!(
            tree.capture_pointer(CaptureRequest::edit(
                PointerCapture::new(mouse, PointerButton::Primary, editor)
                    .with_pointer_lock(true)
                    .with_cancel_on_escape(true)
            ))
        );
        assert_eq!(tree.take_pointer_lock_request(), Some(true));
        assert!(
            tree.dispatch(
                root,
                InputEvent::ImePreedit {
                    text: "仮".into(),
                    selection_utf16: None,
                },
                Default::default(),
            )
            .consumed
        );
        layout(&mut tree, &mut projection.text);
        assert_eq!(
            tree.ime_query(root, &mut projection.text).unwrap().node(),
            editor
        );
        assert!(tree.marked_range_utf16(editor).is_some());
        let initial = projection.update(&mut tree, root);
        assert_eq!(initial.focus, projection.id(editor));
        assert!(node(&initial, projection.id(editor)).supports_action(Action::ReplaceSelectedText));
        let mut consumer = Tree::new(initial, true);
        let mut paint = PaintCache::new();
        let mut draws = DrawList::new();
        let painted_editor = |tree: &UiTree,
                              root,
                              text: &mut TextLayoutCache,
                              paint: &mut PaintCache,
                              draws: &mut DrawList| {
            extract_draw_list(tree, root, text, paint, 1.0, draws);
            draws
                .commands()
                .iter()
                .any(|command| matches!(command, DrawCmd::SdfQuad { fill, .. } if *fill == marker))
        };
        assert!(painted_editor(
            &tree,
            root,
            &mut projection.text,
            &mut paint,
            &mut draws
        ));

        let new_focus = match transition {
            DisplayNone => {
                tree.node_mut(parent)
                    .unwrap()
                    .edit_style(|style| style.display = Display::None)
                    .unwrap();
                None
            }
            SemanticHide => {
                tree.node_mut(parent)
                    .unwrap()
                    .set_semantics(Some(
                        SemanticsNode::default().with(|node| node.flags = F::HIDDEN),
                    ))
                    .unwrap();
                None
            }
            Disable => {
                tree.set_pseudo_state(parent, PseudoState::DISABLED, true);
                None
            }
            ReadOnly => {
                tree.set_pseudo_state(parent, PseudoState::READ_ONLY, true);
                Some(editor)
            }
            Reparent => {
                tree.append_child(destination, parent).unwrap();
                None
            }
            Remove => {
                assert!(tree.remove_subtree(parent));
                None
            }
            Blur => {
                let response =
                    tree.dispatch(root, InputEvent::WindowFocus(false), Default::default());
                assert!(response.consumed);
                assert_eq!(response.pointer_lock, Some(false));
                Some(editor)
            }
            Modal => {
                let dialog = tree.spawn(
                    NodeKind::Box,
                    NodeStyle::default().with(|style| {
                        size(style);
                        style.focus_mode = fret_core::FocusMode::All;
                    }),
                );
                tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
                    root,
                    Layer::new(dialog, LayerKind::Modal),
                ))
                .unwrap();
                Some(dialog)
            }
        };
        if transition != Blur {
            assert_eq!(
                tree.take_pointer_lock_request(),
                Some(false),
                "{transition:?}"
            );
            assert_eq!(
                projection.act(
                    &mut tree,
                    editor,
                    Action::ReplaceSelectedText,
                    Some(ActionData::Value("stale".into()))
                ),
                ActionResult::Ignored,
                "{transition:?}"
            );
        }
        assert_eq!(tree.pointer_capture(mouse), None, "{transition:?}");
        assert_eq!(tree.focused(), new_focus, "{transition:?}");
        assert_eq!(tree.marked_range_utf16(editor), None, "{transition:?}");
        assert_eq!(
            tree.is_text_editing(editor),
            transition == Blur,
            "{transition:?}"
        );
        let release = tree.dispatch(
            root,
            PointerPhase::Up(PointerButton::Primary).at(mouse, point),
            Default::default(),
        );
        assert!(
            release.consumed && release.target.is_none(),
            "{transition:?}"
        );
        let content_before_late_ime = tree.kind(editor).cloned();
        let late_ime = tree.dispatch(
            root,
            InputEvent::TextCommit("late".into()),
            Default::default(),
        );
        assert_eq!(late_ime.consumed, transition == Modal, "{transition:?}");
        assert_eq!(
            tree.kind(editor),
            content_before_late_ime.as_ref(),
            "{transition:?}"
        );
        assert!(tree.pending_actions().is_empty(), "{transition:?}");

        layout(&mut tree, &mut projection.text);
        assert!(
            tree.ime_query(root, &mut projection.text).is_none(),
            "{transition:?}"
        );
        assert_eq!(
            tree.hit_test(root, point) == Some(editor),
            matches!(transition, Disable | ReadOnly | Blur),
            "{transition:?}"
        );
        assert_eq!(
            painted_editor(&tree, root, &mut projection.text, &mut paint, &mut draws),
            matches!(transition, Disable | ReadOnly | Blur | Modal),
            "{transition:?}"
        );
        if transition == Reparent {
            assert_eq!(tree.hit_test(destination, point), Some(editor));
            assert!(painted_editor(
                &tree,
                destination,
                &mut projection.text,
                &mut paint,
                &mut draws
            ));
        }
        if transition == ReadOnly {
            assert!(tree.set_text_selection_utf16(editor, [0, 5]));
            assert_eq!(tree.copy_selection(root), Some("start"));
        }
        let update = projection.update(&mut tree, root);
        assert_eq!(
            update.focus,
            new_focus
                .filter(|_| transition != Blur)
                .map_or(ROOT, |id| projection.id(id)),
            "{transition:?}"
        );
        consumer.update_and_process_changes(update, &mut IgnoreChanges);
        let published = projection.published(&consumer, editor);
        assert_eq!(
            published.is_some(),
            matches!(transition, Disable | ReadOnly | Blur),
            "{transition:?}"
        );
        if let Some(published) = published {
            assert_eq!(published.data().is_disabled(), transition == Disable);
            assert_eq!(
                published.data().supports_action(Action::SetTextSelection),
                transition != Disable
            );
            assert_eq!(
                published
                    .data()
                    .supports_action(Action::ReplaceSelectedText),
                transition == Blur
            );
        }
    }
}

#[test]
fn scroll_routes_in_logical_pixels_and_preserves_descendant_projections() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    tree.node_mut(root)
        .and_then(|mut node| {
            node.edit_style(|style| {
                style.width = Length::Px(100.0);
                style.height = Length::Px(50.0);
                style.direction = LayoutDirection::Rtl;
                style.overflow_x = Overflow::Scroll;
                style.overflow_y = Overflow::Scroll;
            })
        })
        .unwrap();
    let content = box_node(&mut tree, Some(root));
    tree.node_mut(content)
        .and_then(|mut node| {
            node.edit_style(|style| {
                style.width = Length::Px(300.0);
                style.height = Length::Px(300.0);
                style.flex_shrink = 0.0;
            })
        })
        .unwrap();
    let item = box_node(&mut tree, Some(content));
    tree.node_mut(item)
        .and_then(|mut node| {
            node.edit_style(|style| {
                style.position = Position::Absolute;
                style.inset.right = Some(Length::Px(0.0));
                style.inset.top = Length::Px(160.0);
                style.width = Length::Px(40.0);
                style.height = Length::Px(20.0);
            })
        })
        .unwrap();
    let solve = |tree: &mut UiTree| {
        tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 400.0])));
    };
    solve(&mut tree);
    let mut projection = Projection::new(TreeId::ROOT);
    let initial = projection.update(&mut tree, root);
    let scroller = node(&initial, projection.id(root));
    let transform = scroller.children()[0];
    let contents = node(&initial, transform).children()[0];
    assert_eq!(scroller.role(), Role::ScrollView);
    assert_eq!(
        (scroller.scroll_x_min(), scroller.scroll_x_max()),
        (Some(-200.0), Some(0.0))
    );
    assert_eq!(
        (scroller.scroll_y_min(), scroller.scroll_y_max()),
        (Some(0.0), Some(250.0))
    );
    assert_eq!(
        (scroller.scroll_x(), scroller.scroll_y()),
        (Some(0.0), Some(0.0))
    );
    let offset = |x, y| Some(ActionData::SetScrollOffset(Point::new(x, y)));
    let page = Some(ActionData::ScrollUnit(ScrollUnit::Page));
    let item_step = Some(ActionData::ScrollUnit(ScrollUnit::Item));
    let steps = [
        (
            item,
            Action::ScrollIntoView,
            Some(ActionData::ScrollHint(ScrollHint::BottomRight)),
            [0.0, 130.0],
        ),
        (
            root,
            Action::SetScrollOffset,
            offset(-30.0, 90.0),
            [-30.0, 90.0],
        ),
        (root, Action::ScrollUp, page.clone(), [-30.0, 40.0]),
        (root, Action::ScrollDown, page.clone(), [-30.0, 90.0]),
        (root, Action::ScrollLeft, page.clone(), [-130.0, 90.0]),
        (root, Action::ScrollRight, page, [-30.0, 90.0]),
        (root, Action::ScrollRight, item_step, [-6.0, 90.0]),
        (
            root,
            Action::SetScrollOffset,
            offset(-500.0, 500.0),
            [-200.0, 250.0],
        ),
    ];
    for (id, action, _, _) in &steps {
        assert!(node(&initial, projection.id(*id)).supports_action(*action));
    }
    let mut consumer = Tree::new(initial, true);
    for (id, action, data, [x, y]) in steps {
        assert_eq!(
            projection.act(&mut tree, id, action, data),
            ActionResult::Handled
        );
        assert_eq!(tree.scroll_offset(root), [x, y]);
        let delta = projection.update(&mut tree, root);
        assert_eq!(delta.nodes.len(), 2);
        let scroller = node(&delta, projection.id(root));
        assert_eq!(scroller.children(), [transform]);
        let [x, y] = [x, y].map(f64::from);
        assert_eq!(
            (scroller.scroll_x(), scroller.scroll_y()),
            (Some(x), Some(y))
        );
        let transform_node = node(&delta, transform);
        assert_eq!(transform_node.children(), [contents]);
        assert_eq!(
            transform_node.transform(),
            Some(&Affine::translate((-x, -y)))
        );
        consumer.update_and_process_changes(delta, &mut IgnoreChanges);
        assert!(
            consumer
                .state()
                .node_by_tree_local_id(projection.id(item), TreeId::ROOT)
                .is_some()
        );
    }

    for (id, action, data) in [
        (root, Action::SetScrollOffset, None),
        (root, Action::SetScrollOffset, offset(f64::MAX, 0.0)),
        (root, Action::SetScrollOffset, offset(0.0, f64::NAN)),
        (root, Action::ScrollDown, offset(0.0, 1.0)),
        (item, Action::SetScrollOffset, offset(0.0, 1.0)),
        (root, Action::ScrollIntoView, None),
    ] {
        assert_eq!(
            projection.act(&mut tree, id, action, data),
            ActionResult::Ignored
        );
    }
    assert_eq!(tree.scroll_offset(root), [-200.0, 250.0]);
    assert!(projection.updates(&mut tree, root).is_empty());

    tree.node_mut(content)
        .and_then(|mut node| node.edit_style(|style| style.height = Length::Px(350.0)))
        .unwrap();
    solve(&mut tree);
    let resized = projection.update(&mut tree, root);
    assert_eq!(
        node(&resized, projection.id(root)).scroll_y_max(),
        Some(300.0)
    );
    assert_eq!(node(&resized, projection.id(root)).scroll_y(), Some(250.0));
    assert!(
        !resized
            .nodes
            .iter()
            .any(|(id, _)| [transform, contents, projection.id(item)].contains(id))
    );
    consumer.update_and_process_changes(resized, &mut IgnoreChanges);
}

#[test]
fn scrolling_grid_rows_keep_distinct_addresses_across_refresh_reorder_and_overflow() {
    let mut tree = UiTree::new();
    let grid = box_node(&mut tree, None);
    tree.node_mut(grid)
        .unwrap()
        .set_semantics(Some(SemanticsNode::new(R::Grid)))
        .unwrap();
    let cells = std::array::from_fn::<_, 2, _>(|i| {
        let cell = box_node(&mut tree, Some(grid));
        tree.node_mut(cell)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(R::GridCell)))
            .unwrap();
        tree.node_mut(cell)
            .unwrap()
            .set_bounds(Rect::new(0., 20. * i as f32, 10., 10.))
            .unwrap();
        cell
    });
    let mut projection = Projection::new(TreeId::ROOT);
    let mut consumer = None;
    let mut rows = Vec::new();
    for (step, overflow) in [
        Overflow::Scroll,
        Overflow::Scroll,
        Overflow::Visible,
        Overflow::Scroll,
    ]
    .into_iter()
    .enumerate()
    {
        tree.node_mut(grid)
            .unwrap()
            .edit_style(|style| style.overflow_y = overflow)
            .unwrap();
        if step == 2 {
            tree.reorder_children(grid, &[cells[1], cells[0]]).unwrap();
            tree.node_mut(cells[0])
                .unwrap()
                .set_bounds(Rect::new(0., 40., 10., 10.))
                .unwrap();
        }
        tree.mark_dirty(grid, fret_core::DirtyFlags::A11Y);
        for update in projection.updates(&mut tree, grid) {
            let mut ids = std::collections::HashSet::new();
            assert!(update.nodes.iter().all(|(id, _)| ids.insert(*id)));
            match &mut consumer {
                Some(tree) => replay(tree, update),
                None => consumer = Some(Tree::new(update, true)),
            }
        }
        let mut container = projection
            .published(consumer.as_ref().unwrap(), grid)
            .unwrap();
        while container.children().next().unwrap().data().role() != Role::Row {
            container = container.children().next().unwrap();
            assert_eq!(container.data().role(), Role::GenericContainer);
        }
        let ids: Vec<_> = container.children().map(|row| row.locate().0).collect();
        assert_eq!(ids.len(), 2);
        if step == 0 {
            rows = ids;
        } else {
            assert_eq!(ids, rows);
        }
        for (i, row) in container.children().enumerate() {
            assert_eq!(row.data().role(), Role::Row);
            assert_eq!(
                row.children().next().unwrap().locate().0,
                projection.id(cells[i ^ usize::from(step >= 2)])
            );
        }
    }
}
