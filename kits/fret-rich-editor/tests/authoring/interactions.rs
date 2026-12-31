use super::*;
use fret_core::semantics::SemanticsRole as Role;
const B: Rect = Rect::new(8., 10., 360., 280.);
#[test]
fn slash_navigation_and_atomic_commands() {
    let mut c = TextLayoutCache::with_bundled_fonts();
    let mut v = view(vec![para(""); 8]);
    let end = point(&v, 7, 0);
    v.set_selection(end, end).unwrap();
    v.type_text("/").unwrap();
    assert!(v.slash_menu().unwrap().items.len() >= 12);
    v.type_text("head").unwrap();
    v.prepare_frame(B, &mut c);
    let menu = v.slash_menu().unwrap();
    assert_eq!(menu.trigger_range, 0..5);
    assert_eq!(menu.query, "head");
    assert_eq!(menu.items.len(), 3);
    assert!(menu.anchor_rect.y < v.query().caret_rect().unwrap().y);
    let mut nodes = vec![];
    v.companion_semantics(&mut nodes);
    assert_eq!(
        nodes
            .iter()
            .filter(|i| i.node.role == Role::MenuItem)
            .count(),
        3
    );
    for (key, highlight) in [(RichKey::Up, 2), (RichKey::Down, 0), (RichKey::Down, 1)] {
        v.key(key, false, &mut c).unwrap();
        assert_eq!(v.slash_menu().unwrap().highlighted, highlight);
        assert!(v.is_focused());
    }
    v.key(RichKey::Enter, false, &mut c).unwrap();
    assert!(v.is_focused());
    assert!(v.slash_menu().is_none());
    assert_eq!(
        v.state().export_blocks()[7],
        Block::new(Heading { level: 2 }, "")
    );
    v.undo().unwrap();
    assert_eq!(v.state().export_blocks()[7], para("/head"));
    v.type_text(" /table").unwrap();
    assert!(v.slash_menu_key(RichKey::Tab).unwrap());
    assert!(matches!(v.state().export_blocks()[8].kind, Table { .. }));
    v.undo().unwrap();
    assert_eq!(v.state().export_blocks()[7], para("/head /table"));
    v.set_slash_commands(vec![
        SlashCommandItem::new(
            "custom",
            "Custom",
            SlashCommandAction::Custom("host".into()),
        )
        .with_keyword("find"),
    ]);
    v.type_text(" /find").unwrap();
    assert_eq!(v.execute_slash_command().unwrap().as_deref(), Some("host"));
}
#[test]
fn dismiss_without_focus_or_text_loss() {
    for i in 0..5 {
        let mut v = view(vec![para("")]);
        v.type_text("url/").unwrap();
        assert!(v.slash_menu().is_none());
        v.type_text(" /co").unwrap();
        assert!(v.slash_menu().is_some());
        match i {
            0 => {
                assert!(v.slash_menu_key(RichKey::Escape).unwrap());
                assert!(v.is_focused());
            }
            1 => v.set_focused(false),
            2 => {
                compose(&mut v);
                assert!(v.is_composing())
            }
            3 => v.type_text(" ").unwrap(),
            _ => {
                let p = point(&v, 0, 0);
                v.set_selection(p, p).unwrap();
            }
        }
        assert!(v.slash_menu().is_none());
        assert_eq!(
            v.state().editable_at(0).unwrap().text(),
            if i == 3 { "url/ /co " } else { "url/ /co" }
        );
    }
}
#[test]
fn toolbar_covers_reversed_multi_leaf_selection_and_skips_code() {
    let mut v = view(vec![para("abc"), code("skip"), para("def")]);
    let (a, b) = (point(&v, 0, 1), point(&v, 2, 2));
    v.set_selection(b, a).unwrap();
    v.prepare_frame(B, &mut TextLayoutCache::with_bundled_fonts());
    assert_eq!(v.selection_toolbar().unwrap().bold, MarkPresence::None);
    v.apply(Step::AddMark(
        a.block(),
        MarkSpan::new(1..3, MarkKind::Bold),
    ))
    .unwrap();
    assert_eq!(v.selection_toolbar().unwrap().bold, MarkPresence::Partial);
    let original = v.state().export_blocks();
    assert!(v.toggle_mark(MarkKind::Bold).unwrap());
    assert_eq!(v.selection_toolbar().unwrap().bold, MarkPresence::All);
    assert!(v.undo().unwrap());
    assert_eq!(original, v.state().export_blocks());
    assert_eq!(v.selection(), Some([b, a]));
    v.redo().unwrap();
    v.toggle_mark(MarkKind::Bold).unwrap();
    assert_eq!(v.selection_toolbar().unwrap().bold, MarkPresence::None);
    v.toggle_mark(MarkKind::Link("dest".into())).unwrap();
    assert_eq!(
        v.selection_toolbar().unwrap().link_url.as_deref(),
        Some("dest")
    );
    v.toggle_mark(MarkKind::Link("other".into())).unwrap();
    assert_eq!(v.selection_toolbar().unwrap().link, MarkPresence::None);
    v.prepare_frame(B, &mut TextLayoutCache::with_bundled_fonts());
    let mut nodes = vec![];
    v.companion_semantics(&mut nodes);
    assert!(nodes.iter().any(|i| i.node.role == Role::Toolbar));
    v.set_selection(point(&v, 1, 0), point(&v, 1, 3)).unwrap();
    assert!(v.selection_toolbar().is_none());
}
#[test]
fn scrolling_selection_out_of_view_retires_toolbar() {
    let mut v = view(vec![para("abc"); 50]);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut nodes = vec![];
    v.set_selection(point(&v, 0, 0), point(&v, 0, 3)).unwrap();
    let selection = v.selection();
    for visible in [true, false, true] {
        v.jump_to_row(if visible { 0 } else { 30 });
        v.prepare_frame(B, &mut cache);
        assert_eq!(v.selection(), selection);
        assert_eq!(v.selection_toolbar().is_some(), visible);
        v.companion_semantics(&mut nodes);
        assert_eq!(nodes.iter().any(|i| i.node.role == Role::Toolbar), visible);
    }
}
#[test]
fn reorder_both_directions_without_drag_allocations() {
    let original = vec![
        para("a"),
        Block::new(TaskListItem { checked: false }, "b"),
        para("c"),
    ];
    let mut v = view(original.clone());
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for down in [true, false] {
        v.prepare_frame(B, &mut cache);
        let [a, b, c] = [0, 1, 2].map(|i| point(&v, i, 0).block());
        let [ra, rb, rc] = [a, b, c].map(|id| v.query().block_rect(id).unwrap());
        let h = v.hover_block_at([50., rb.y + 1.]).unwrap();
        assert_eq!(h.block_id, b);
        assert!(h.handle_rect.x + h.handle_rect.width <= rb.x);
        let top = [24., ra.y + 1.];
        let bottom = [24., rc.y + rc.height - 1.];
        assert!(v.begin_block_drag(b, [h.handle_rect.x, rb.y + 1.]));
        assert!(v.update_block_drag([0., 0.]).is_none());
        let info = allocation_counter::measure(|| {
            for _ in 0..64 {
                assert!(v.update_block_drag(top).is_some());
                assert!(v.update_block_drag(bottom).is_some());
            }
        });
        assert_eq!((info.count_total, info.bytes_total), (0, 0));
        let t = v
            .update_block_drag(if down { bottom } else { top })
            .unwrap();
        assert_eq!(
            (t.index, t.post_removal_index),
            if down { (3, 2) } else { (0, 0) }
        );
        assert!(v.finish_block_drag().unwrap());
        assert_eq!(
            v.state().child(ParentId::Root, t.post_removal_index),
            Some(b)
        );
        assert!(v.undo().unwrap());
        assert_eq!(v.state().export_blocks(), original);
    }
}
#[test]
fn reject_descendant_depth_and_list_schema() {
    let blocks = vec![
        Block::new(Quote, "owner").with_children(vec![para("child")]),
        Block::new(BulletListItem, "list").with_children(vec![para("child")]),
        Block::new(Heading { level: 2 }, "title"),
    ];
    let mut schema = DocumentSchema::default();
    schema.max_depth = 2;
    let mut v = RichEditorView::new(
        RichDocument::new(DocumentId(1.try_into().unwrap()), schema, blocks).unwrap(),
        Default::default(),
        Default::default(),
    );
    v.prepare_frame(B, &mut TextLayoutCache::with_bundled_fonts());
    for (source, dest) in [(0, 1), (0, 3), (4, 3)] {
        let target = v.query().block_rect(point(&v, dest, 0).block()).unwrap();
        assert!(v.begin_block_drag(point(&v, source, 0).block(), [24., 12.]));
        assert!(v.update_block_drag([24., target.y + 1.]).is_none());
        assert!(!v.finish_block_drag().unwrap());
    }
}

#[test]
fn commands_respect_table_and_list_schema() {
    let grid = Block::table(vec![vec!["name", "value"]]);
    let mut v = view(vec![grid.clone()]);
    v.type_text("/divider").unwrap();
    v.execute_slash_command().unwrap();
    assert_eq!(v.state().export_blocks(), [grid, Block::new(Divider, "")]);
    let mut v = view(vec![
        Block::new(BulletListItem, "list").with_children(vec![para("")]),
    ]);
    let p = point(&v, 1, 0);
    v.set_selection(p, p).unwrap();
    v.type_text("/").unwrap();
    assert!(v.slash_menu().unwrap().items.iter().all(|item| !matches!(
        item.action,
        SlashCommandAction::InsertTable { .. }
            | SlashCommandAction::InsertDivider
            | SlashCommandAction::Convert(Heading { .. })
    )));
}
#[test]
fn companion_budget_and_ime_action_guard() {
    use fret_core::semantics::SemanticsActions;
    let mut v = RichEditorView::new(
        RichDocument::new(
            DocumentId(1.try_into().unwrap()),
            Default::default(),
            vec![Block::new(TaskListItem { checked: false }, "a"); 100],
        )
        .unwrap(),
        RichEditorConfig::default().with(|c| c.projection.max_runs = 2),
        Default::default(),
    );
    let mut items = vec![];
    v.prepare_frame(B, &mut TextLayoutCache::with_bundled_fonts());
    v.companion_semantics(&mut items);
    assert_eq!(items.len(), 2);
    compose(&mut v);
    let stamp = v.input_status().stamp();
    assert!(
        !v.apply_companion_semantic_action(items[0].block_id, SemanticsActions::ACTIVATE)
            .unwrap()
    );
    assert_eq!(stamp, v.input_status().stamp());
    v.companion_semantics(&mut items);
    assert!(items.is_empty());
}

#[test]
fn select_code_flattens_marked_objects_and_mounts_immediately() {
    let mut block = para("");
    block.content = InlineContent::from_parts(
        "a\u{fffc} ",
        vec![(1, InlineObject::default())],
        vec![MarkSpan::new(0..1, MarkKind::Bold)],
    )
    .unwrap();
    let mut v = view(vec![block]);
    let p = point(&v, 0, 5);
    v.set_selection(p, p).unwrap();
    v.type_text("/code").unwrap();
    let before = v.state().export_blocks();
    assert_eq!(v.select_slash_command(100), Err(DocError::InvalidBoundary));
    v.select_slash_command(0).unwrap();
    assert_eq!(v.mounted(p.block()).unwrap().rope().to_string(), "a� ");
    assert!(v.undo().unwrap());
    assert_eq!(v.state().export_blocks(), before);
}
#[test]
fn companion_hidden_actions_and_offscreen_links_are_absent() {
    use fret_core::semantics::SemanticsActions as Actions;
    let mut p = para("");
    let text = "line\n".repeat(60) + "link";
    p.content = InlineContent::from_parts(
        &text,
        vec![],
        vec![MarkSpan::new(
            text.len() - 4..text.len(),
            MarkKind::Link("url".into()),
        )],
    )
    .unwrap();
    let mut v = view(vec![
        p,
        Block::new(Toggle { collapsed: true }, "toggle")
            .with_children(vec![Block::new(TaskListItem { checked: false }, "task")]),
    ]);
    let task = v.state().block_at_rank(2).unwrap();
    assert!(
        !v.apply_companion_semantic_action(task, Actions::ACTIVATE)
            .unwrap()
    );
    v.prepare_frame(B, &mut TextLayoutCache::with_bundled_fonts());
    let mut items = vec![];
    v.companion_semantics(&mut items);
    assert!(
        !items
            .iter()
            .any(|x| matches!(x.node.role, Role::Group | Role::Link))
    );
}
#[test]
fn slash_companion_dispatches_specific_visible_item() {
    use fret_core::semantics::SemanticsActions as Actions;
    let mut v = view(vec![para("")]);
    v.type_text("/head").unwrap();
    v.prepare_frame(B, &mut TextLayoutCache::with_bundled_fonts());
    let mut items = vec![];
    v.companion_semantics(&mut items);
    let item = items
        .iter()
        .filter(|x| x.node.role == Role::MenuItem)
        .nth(1)
        .unwrap();
    assert!(
        v.apply_companion_sub_action(item.block_id, item.sub_id, Actions::ACTIVATE)
            .unwrap()
    );
    assert_eq!(
        v.state().export_blocks(),
        [Block::new(Heading { level: 2 }, "")]
    );
    assert!(
        !v.apply_companion_sub_action(item.block_id, item.sub_id, Actions::ACTIVATE)
            .unwrap()
    );
}
#[test]
fn expanded_drop_follows_last_descendant_and_stale_geometry_is_ignored() {
    let mut v = view(vec![
        Block::new(Quote, "owner").with_children(vec![para("child")]),
        para("next"),
        para("source"),
    ]);
    v.prepare_frame(B, &mut TextLayoutCache::with_bundled_fonts());
    let [owner, child, next, source] = [0, 1, 2, 3].map(|i| point(&v, i, 0).block());
    let [r, c, n] = [owner, child, next].map(|id| v.query().block_rect(id).unwrap());
    let pos = [32., r.y + r.height - 1.];
    assert!(v.hover_block_at(pos).is_some());
    assert!(v.begin_block_drag(source, pos));
    assert!(v.drag_handle().is_none());
    let info = allocation_counter::measure(|| {
        let t = v.update_block_drag(pos).unwrap();
        assert_eq!((t.parent, t.index), (ParentId::Root, 1));
        assert!(t.indicator_rect.y >= c.y + c.height - 1.);
        assert!(
            v.update_block_drag([32., (c.y + c.height + n.y) * 0.5])
                .is_some()
        );
    });
    assert_eq!((info.bytes_total, info.count_total), (0, 0));
    v.cancel_block_drag();
    v.apply(Step::text(source, 0..0, "x")).unwrap();
    assert!(v.hover_block_at(pos).is_none());
}

#[test]
fn table_grip_tracks_viewport_and_row_count_is_independent_of_width() {
    let mut v = view(vec![Block::table(vec![vec!["a", "b"]; 3]), para("after")]);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(B, &mut cache);
    let mut items = vec![];
    v.companion_semantics(&mut items);
    let table = items.iter().find(|i| i.node.role == Role::Table).unwrap();
    assert_eq!(table.node.size_of_set, Some(3));
    assert_eq!(
        table.node.properties.as_ref().unwrap().column_count,
        Some(2)
    );
    assert_eq!(
        items
            .iter()
            .filter(|i| i.node.role == Role::Row && i.node.size_of_set == Some(3))
            .count(),
        3
    );
    let bounds = Rect::new(8., 10., 360., 48.);
    v.prepare_frame(bounds, &mut cache);
    v.set_scroll(36.);
    v.prepare_frame(bounds, &mut cache);
    let handle = v.hover_block_at([30., bounds.y + 10.]).unwrap();
    assert_eq!(handle.block_id, table.block_id);
    assert!(
        handle.handle_rect.y >= bounds.y
            && handle.handle_rect.y + handle.handle_rect.height <= bounds.y + bounds.height
    );
}

#[test]
fn slash_code_snaps_caret_after_rejoining_crlf() {
    let mut v = view(vec![para("a\r/old\nb")]);
    let p = point(&v, 0, 2);
    v.set_selection(p, point(&v, 0, 6)).unwrap();
    v.type_text("/code").unwrap();
    v.execute_slash_command().unwrap();
    assert_eq!(v.mounted(p.block()).unwrap().rope().to_string(), "a\r\nb");
    assert_eq!(v.selection(), Some([point(&v, 0, 1); 2]));
}

#[test]
fn overscan_grip_requires_positive_viewport_intersection() {
    let mut v = view(vec![para("row"); 20]);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(B, &mut cache);
    let id = point(&v, 0, 0).block();
    let r = v.query().block_rect(id).unwrap();
    assert!(v.hover_block_at([32., r.y + 1.]).is_some());
    v.set_scroll(f64::from(r.height + 1.));
    v.prepare_frame(B, &mut cache);
    assert!(v.hover_block_at([32., B.y + 1.]).is_none());
    assert!(v.drag_handle().is_none());
}

#[test]
fn slash_ids_follow_the_catalog_only_for_the_current_opening() {
    use fret_core::semantics::SemanticsActions as Actions;
    let mut v = view(vec![para("")]);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.type_text("/").unwrap();
    let menu = v.slash_menu().unwrap();
    let id = menu.trigger_block;
    let paragraph = menu.items[0].sub_id;
    let divider = menu
        .items
        .iter()
        .find(|item| item.id == "divider")
        .unwrap()
        .sub_id;
    v.type_text("div").unwrap();
    v.prepare_frame(B, &mut cache);
    assert_eq!(v.slash_menu().unwrap().items[0].sub_id, divider);
    assert!(
        !v.apply_companion_sub_action(id, paragraph, Actions::ACTIVATE)
            .unwrap()
    );
    v.key(RichKey::Backspace, false, &mut cache).unwrap();
    v.type_text("v").unwrap();
    assert_eq!(v.slash_menu().unwrap().items[0].sub_id, divider);
    v.dismiss_slash_menu();
    v.type_text(" /div").unwrap();
    v.prepare_frame(B, &mut cache);
    let fresh = v.slash_menu().unwrap().items[0].sub_id;
    assert_ne!(fresh, divider);
    assert!(
        !v.apply_companion_sub_action(id, divider, Actions::ACTIVATE)
            .unwrap()
    );
    assert!(
        v.apply_companion_sub_action(id, fresh, Actions::ACTIVATE)
            .unwrap()
    );
}
