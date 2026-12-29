use super::*;

#[test]
fn edit_reservations_reclaim_overscan_and_survive_a_full_visible_window() {
    use fret_core::{InputEvent, SeatId, text::TextLayoutCache};
    let (mut tree, mut store, mut mounted) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 40px) {
        for item in @virtual(rows, extent: 20px, capacity: 2, overscan: 1) {
            text_input(key: f"{item}", value: f"Row {item}")
        }
    }
}
"#,
        window(1, 1, 0..8, 0..1, vec![], vec![]),
    );
    let list = mounted.named_node("list").unwrap();
    let editor = tree.find_by_key(list, "0").unwrap();
    let other = tree.find_by_key(list, "1").unwrap();
    let first = tree.occupant_id(editor).unwrap();
    let second = tree.occupant_id(other).unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([120.0, 40.0]));
    let mut text = TextLayoutCache::new();
    tree.layout(layout());
    assert!(tree.set_focus_in(mounted.root(), editor));
    assert!(tree.set_focus_for_seat(mounted.root(), SeatId(1), other));
    tree.set_text_authoritative(editor, "Edit").unwrap();
    assert!(
        tree.dispatch(
            mounted.root(),
            InputEvent::ImePreedit {
                text: "Draft".into(),
                selection_utf16: None
            },
            Default::default(),
        )
        .consumed
    );
    let before = tree.ime_query(mounted.root(), &mut text).unwrap();
    assert!(!before.clipped);
    assert!(before.marked_range_utf16.is_some());
    let draft = tree.text_edit(editor).unwrap().draft().to_owned();

    mounted
        .set_virtual_adapter(
            &mut tree,
            &mut store,
            "rows",
            window(1, 2, 0..8, 4..5, vec![], vec![]),
        )
        .unwrap();
    assert!(first.is_live_in(&tree));
    assert!(second.is_live_in(&tree));
    assert!(tree.find_by_key(list, "4").is_some());
    assert!(tree.find_by_key(list, "3").is_none());
    assert!(tree.find_by_key(list, "5").is_none());
    assert_eq!(tree.text_edit(editor).unwrap().draft(), draft);

    mounted
        .set_virtual_adapter(
            &mut tree,
            &mut store,
            "rows",
            window(1, 3, 0..8, 4..6, vec![], vec![]),
        )
        .unwrap();
    tree.layout(layout());
    assert!(tree.set_scroll_offset(list, [0.0, 80.0]));
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    assert!(first.is_live_in(&tree));
    assert!(second.is_live_in(&tree));
    assert_eq!(tree.focused_for_seat(SeatId(1)), Some(other));
    assert!(tree.find_by_key(list, "4").is_some());
    let next = tree.find_by_key(list, "5").unwrap();
    assert_eq!(tree.text_edit(next).unwrap().draft(), "Row 5");
    let clipped = tree.ime_query(mounted.root(), &mut text).unwrap();
    assert_eq!(clipped.node, editor);
    assert_eq!(clipped.marked_range_utf16, before.marked_range_utf16);
    assert!(clipped.clipped);
    assert_eq!(
        (clipped.cursor_area.width, clipped.cursor_area.height),
        (0.0, 0.0)
    );

    assert!(
        tree.dispatch(
            mounted.root(),
            InputEvent::TextCommit("Draft".into()),
            Default::default()
        )
        .consumed
    );
    tree.clear_focus_for_seat(SeatId::PRIMARY);
    tree.clear_focus_for_seat(SeatId(1));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert!(!first.is_live_in(&tree));
    assert!(!second.is_live_in(&tree));
    assert!(tree.find_by_key(list, "0").is_none());
    assert!(tree.find_by_key(list, "1").is_none());
    assert_eq!(tree.text_edit(next).unwrap().draft(), "Row 5");
}

#[test]
fn both_editors_on_one_virtual_row_hold_its_reservation_until_the_last_seat_blurs() {
    use fret_core::{
        InputDeviceId, InputEvent, PointerDispatchOptions, SeatId, text::TextLayoutCache,
    };

    let (mut tree, mut store, mut mounted) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 40px) {
        for item in @virtual(rows, extent: 20px, capacity: 2, overscan: 0) {
            row(key: f"{item}") {
                text_input(w: 60px, value: "Left")
                text_input(w: 60px, value: "Right")
            }
        }
    }
}
"#,
        window(1, 1, 0..8, 0..1, vec![], vec![]),
    );
    let list = mounted.named_node("list").unwrap();
    let row = tree.find_by_key(list, "0").unwrap();
    let [left, right] = tree.children(row).try_into().unwrap();
    let occupants = [row, left, right].map(|node| tree.occupant_id(node).unwrap());
    let layout = || LayoutPass::new(ViewportMetrics::new([120.0, 40.0]));
    tree.layout(layout());
    let seat = SeatId(1);
    let device = InputDeviceId(2);
    tree.set_pointer_device_seat(device, seat);
    assert!(tree.set_focus_in(mounted.root(), left));
    assert!(tree.set_focus_for_seat(mounted.root(), seat, right));
    let root = mounted.root();
    let dispatch = |tree: &mut UiTree, event| {
        tree.dispatch_with_pointer_options(
            root,
            event,
            Default::default(),
            PointerDispatchOptions {
                device: Some(device),
                ..Default::default()
            },
        )
        .consumed
    };
    assert!(dispatch(
        &mut tree,
        InputEvent::ImePreedit {
            text: "編集中".into(),
            selection_utf16: None
        }
    ));
    let marked = tree.marked_range_utf16(right);
    assert!(marked.is_some());

    mounted
        .set_virtual_adapter(
            &mut tree,
            &mut store,
            "rows",
            window(1, 2, 0..8, 4..6, vec![], vec![]),
        )
        .unwrap();
    assert!(tree.set_scroll_offset_for_reveal_f64(list, [0.0, 80.0]));
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    assert!(occupants.iter().all(|id| id.is_live_in(&tree)));
    let mut text = TextLayoutCache::new();
    assert!(tree.ime_query(root, &mut text).unwrap().clipped);
    assert!(tree.find_by_key(list, "4").is_some() && tree.find_by_key(list, "5").is_some());

    tree.clear_focus_for_seat(SeatId::PRIMARY);
    mounted.flush(&mut tree, &mut store).unwrap();
    assert!(occupants.iter().all(|id| id.is_live_in(&tree)));
    assert_eq!(tree.focused_for_seat(seat), Some(right));
    assert_eq!(tree.marked_range_utf16(right), marked);
    assert!(dispatch(&mut tree, InputEvent::TextCommit("完了".into())));
    assert!(tree.text_edit(right).unwrap().draft().ends_with("完了"));

    tree.clear_focus_for_seat(seat);
    mounted.flush(&mut tree, &mut store).unwrap();
    assert!(occupants.iter().all(|id| !id.is_live_in(&tree)));
}

#[test]
fn staged_delete_and_reinsert_retires_the_pinned_composition() {
    use fret_core::InputEvent;

    let source = r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 20px) {
        for item in @virtual(rows, extent: 20px, capacity: 2, overscan: 0) {
            text_input(key: f"{item}", value: f"Row {item}")
        }
    }
}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", window(1, 1, 10..16, 0..1, vec![], vec![]))
        .unwrap();
    let mut mounted = parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount_with_virtual_adapters(
            &mut tree,
            &mut store,
            "Main",
            MountOptions::default(),
            adapters,
        )
        .unwrap();
    let list = mounted.named_node("list").unwrap();
    let editor = tree.find_by_key(list, "10").unwrap();
    let old = tree.occupant_id(editor).unwrap();
    let root = mounted.root();
    tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 20.0])));
    assert!(tree.set_focus_in(root, editor));
    assert!(
        tree.dispatch(
            root,
            InputEvent::ImePreedit {
                text: "draft".into(),
                selection_utf16: None
            },
            Default::default()
        )
        .consumed
    );
    mounted
        .stage_virtual_adapter("rows", window(1, 2, 10..16, 1..2, vec![], vec![]))
        .unwrap();
    mounted.flush(&mut tree, &mut store).unwrap();
    assert!(old.is_live_in(&tree));
    assert!(tree.text_commit_is_ime(editor));

    mounted
        .stage_virtual_adapter("rows", window(1, 3, 11..16, 0..1, vec![], vec![]))
        .unwrap();
    mounted
        .stage_virtual_adapter("rows", window(1, 4, 10..16, 0..2, vec![], vec![]))
        .unwrap();
    assert!(old.is_live_in(&tree));
    mounted.flush(&mut tree, &mut store).unwrap();
    let recreated = tree.find_by_key(list, "10").unwrap();
    assert!(!old.is_live_in(&tree));
    assert!(!tree.text_commit_is_ime(recreated));
    assert_eq!(tree.text_edit(recreated).unwrap().draft(), "Row 10");
    assert_ne!(tree.focused(), Some(recreated));
}

#[test]
fn complex_virtual_rows_keep_composing_editors_through_growth_scroll_and_release() {
    use fret_core::{InputEvent, SeatId};

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
action saved(String)
component Editor(start: Int) {
    state draft: String = f"draft {start}"
    row {
        text_input(key: "editor", value <=> draft using .enter)
        button { on click => emit saved(draft) }
    }
}
component Row(start: Int) { col(key: f"row-{start}") { Editor(start: start) } }
export component Main() {
    scroll_view &list(w: 180px, h: 64px) {
        for item in @virtual(rows, extent: 32px, capacity: 4, overscan: 0) { Row(start: item) }
    }
}
"#,
    )
    .unwrap();
    let mut adapters = VirtualAdapters::default();
    let sparse = |revision, visible: Range<usize>| {
        let revision = VirtualRevision {
            generation: 1,
            revision,
        };
        VirtualWindowSnapshot::new(
            revision,
            Arc::new(Keys(revision, (0..10).collect())),
            VirtualAxisWindow {
                count: 10,
                visible: visible.clone(),
                sticky: vec![],
                pinned: vec![],
                sizes: VirtualAxisSize::Fixed(32.0),
            },
            None,
            visible.map(|row| VirtualWindowItem {
                row,
                column: None,
                value: (row as i64).into(),
                fields: vec![],
            }),
        )
        .unwrap()
    };
    adapters.insert("rows", sparse(1, 0..2)).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let first = tree.find_by_key(list, "row-0").unwrap();
    let editor = tree.find_by_key(first, "editor").unwrap();
    let occupant = tree.occupant_id(editor).unwrap();
    let root = mount.root();
    let layout = || LayoutPass::new(ViewportMetrics::new([180.0, 64.0]));
    tree.layout(layout());
    assert!(tree.set_focus_in(root, editor));
    assert!(
        tree.dispatch(
            root,
            InputEvent::ImePreedit {
                text: "仮入力".into(),
                selection_utf16: Some(fret_core::text::Utf16Range::new(1, 2))
            },
            Default::default()
        )
        .consumed
    );
    let edit = tree.text_edit(editor).unwrap();
    let selection = edit.selection();
    let draft = edit.draft().to_owned();
    assert!(tree.text_commit_is_ime(editor));
    for (revision, visible, scroll) in [
        (2, 0..3, 0.0),
        (3, 4..6, 128.0),
        (4, 0..1, 0.0),
        (5, 4..6, 128.0),
    ] {
        let _ = tree.set_scroll_offset(list, [0.0, scroll]);
        mount
            .set_virtual_adapter(&mut tree, &mut store, "rows", sparse(revision, visible))
            .unwrap();
        tree.layout(layout());
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(occupant.is_live_in(&tree));
        assert_eq!(tree.find_by_key(first, "editor"), Some(editor));
        assert_eq!(tree.focused(), Some(editor));
        assert_eq!(tree.text_edit(editor).unwrap().selection(), selection);
        assert_eq!(tree.text_edit(editor).unwrap().draft(), draft);
        assert!(tree.text_commit_is_ime(editor));
    }
    assert!(tree.discard_text_preedit(root, editor));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(occupant.is_live_in(&tree));
    tree.clear_focus_for_seat(SeatId::PRIMARY);
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(!occupant.is_live_in(&tree));
    assert!(tree.find_by_key(list, "row-0").is_none());
    let fourth = tree.find_by_key(list, "row-4").unwrap();
    let editor = tree.find_by_key(fourth, "editor").unwrap();
    assert!(tree.set_focus_in(root, editor));
    let replacement = window(1, 6, 5..10, 0..2, vec![], vec![]);
    mount
        .set_virtual_adapter(&mut tree, &mut store, "rows", replacement)
        .unwrap();
    assert!(tree.kind(editor).is_none());
    assert_ne!(tree.focused(), Some(editor));
}

#[test]
fn adapter_reorders_live_rows_after_reaping_an_exiting_sibling() {
    let bundle = FretBundle::compile_single_module(r#"@fret(1)
extern readonly shown: Bool
extern readonly rows: VirtualAdapter<Int>
keyframes leave { from { opacity: 1.0 } to { opacity: 0.0 } }
export component Main() {
    scroll_view &list(w: 120px, h: 80px) {
        if shown {
            frame &exit(h: 20px) @animation(frames: leave, track: "leave", duration: 200ms, curve: .linear, phase: .exit)
        }
        for item in @virtual(rows, extent: 20px, capacity: 2, overscan: 0) { text(f"{item}") }
    }
}
"#).unwrap();
    let snapshot = |revision, items: [(u64, i64); 2]| {
        VirtualAdapterSnapshot::new(
            1,
            revision,
            items
                .into_iter()
                .map(|(key, value)| (ValueKey::U64(key), value.into()))
                .collect(),
            0..2,
            VirtualRowSize::Fixed(20.0),
        )
        .unwrap()
    };
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", snapshot(1, [(1, 10), (2, 20)]))
        .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let shown = store.path("shown");
    assert!(store.set(shown, true.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[shown])
                .with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let exit = mount.named_node("exit").unwrap();
    let [(_, first), (_, second)] = rows(&tree, list).try_into().unwrap();
    let occupants = [first, second].map(|node| tree.occupant_id(node).unwrap());
    tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 80.0])));
    assert!(store.set(shown, false.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.is_exiting_snapshot(exit));
    assert_eq!(tree.parent(exit), Some(list));
    assert!(tree.tick_animations(0.21));
    assert!(tree.kind(exit).is_some());

    let next = snapshot(2, [(2, 21), (1, 11)]);
    mount
        .set_virtual_adapter(&mut tree, &mut store, "rows", next.clone())
        .unwrap();
    assert!(tree.kind(exit).is_none());
    assert_eq!(tree.children(list), [second, first]);
    assert_eq!(rows(&tree, list), [(21, second), (11, first)]);
    assert!(occupants.iter().all(|occupant| occupant.is_live_in(&tree)));
    assert!(
        mount
            .set_virtual_adapter(&mut tree, &mut store, "rows", next)
            .is_err()
    );
}

#[test]
fn sibling_loop_branch_flip_preserves_keyed_editor_occupant_and_draft() {
    use fret_core::InputEvent;

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly extra: Bool
component Editor() {
    state draft: String = "saved"
    text_input(key: "editor", value <=> draft using .enter)
}
export component Main() {
    let ids = [1]
    col {
        if extra { for id in ids key id { text(f"{id}") } }
        for id in ids key id { Editor() }
    }
}
"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let extra = store.path("extra");
    assert!(store.set(extra, true.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[extra]),
        )
        .unwrap();
    let root = mount.root();
    let editor = tree.find_by_key(root, "editor").unwrap();
    let occupant = tree.occupant_id(editor).unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 100.0])));
    assert!(tree.set_focus_in(root, editor));
    assert!(
        tree.dispatch(
            root,
            InputEvent::TextCommit(" draft".into()),
            Default::default()
        )
        .consumed
    );
    let draft = tree.text_edit(editor).unwrap().draft().to_owned();
    assert_ne!(draft, "saved");
    for shown in [false, true] {
        assert!(store.set(extra, shown.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.find_by_key(root, "editor"), Some(editor));
        assert!(occupant.is_live_in(&tree));
        assert_eq!(tree.focused(), Some(editor));
        assert_eq!(tree.text_edit(editor).unwrap().draft(), draft);
    }
}
