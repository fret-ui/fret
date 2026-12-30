use fret_core::{FocusMode, InputEvent, NodeId, PseudoState, UiTree};
use fret_data::{
    DataStore, PathPrivacy, UiValue, parse_blueprint,
    patch::{MountOptions, mount_blueprint, patch_blueprint},
    runtime::MountedBundle,
};
use fret_render::Color;

fn mount(source: &str, tree: &mut UiTree, store: &mut DataStore) -> MountedBundle {
    mount_blueprint(tree, store, parse_blueprint(source).unwrap(), "Main", None).unwrap()
}

fn reload(source: &str, tree: &mut UiTree, store: &mut DataStore, mount: &mut MountedBundle) {
    patch_blueprint(tree, store, mount, parse_blueprint(source).unwrap()).unwrap();
}

fn text(tree: &UiTree, node: NodeId) -> &str {
    tree.text_content(node).unwrap().as_str()
}

#[test]
fn inserting_an_editor_before_a_named_editor_preserves_active_composition() {
    const SOURCE: &str = r#"@fret(1)
export component Main() {
    state title: String = "Title"
    state query: String = "Search"
    col &form { text_input &name(value <=> title using .enter) }
}
"#;
    for inserted in ["text_input", "text_input &search"] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mounted = mount(SOURCE, &mut tree, &mut store);
        let field = mounted.named_node("name").unwrap();
        assert!(tree.set_focus_in(mounted.root(), field));
        for event in [
            InputEvent::TextCommit("Draft".into()),
            InputEvent::ImePreedit {
                text: "输入".into(),
                selection_utf16: None,
            },
        ] {
            assert!(
                tree.dispatch(mounted.root(), event, Default::default())
                    .consumed
            );
        }
        let mark = tree.marked_range_utf16(field).unwrap();
        let draft = tree.text_edit(field).unwrap().draft().to_owned();
        assert!(draft.contains("Draft"));
        let revised = SOURCE.replace(
            "col &form {",
            &format!("col &form {{ {inserted}(value <=> query using .enter);"),
        );
        reload(&revised, &mut tree, &mut store, &mut mounted);
        let [query, title]: [NodeId; 2] = tree
            .children(mounted.named_node("form").unwrap())
            .try_into()
            .unwrap();
        assert_eq!(field, title);
        assert_ne!(query, title);
        assert_eq!(tree.focused(), Some(title));
        assert_eq!(tree.text_edit(title).unwrap().draft(), draft);
        assert_eq!(tree.marked_range_utf16(title), Some(mark));
        assert!(tree.marked_range_utf16(query).is_none());
        assert_eq!(tree.text_edit(query).unwrap().draft(), "Search");
    }
}

#[test]
fn removing_one_scoped_attachment_preserves_the_other_under_the_same_key() {
    use fret_compiler::{MemoryPackageFs, Severity, compile_package, diff_app_abi};
    use fret_data::runtime::FretBundle;

    let source = r#"@fret(1)
export component Main() {
    col {
        col &left { host_slot(key: "fields") }
        col &right { host_slot(key: "fields") }
    }
}
"#;
    let revised = source.replace(
        "col &right { host_slot(key: \"fields\") }",
        "col &right { text(\"Empty\") }",
    );
    let compile = |source: &str| {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "fret.toml",
            "[package]\nname='panel'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n",
        );
        fs.insert_text("main.fret", source);
        let output = compile_package(&fs, "", None, &Default::default());
        assert!(
            output
                .diagnostics
                .iter()
                .all(|item| item.severity != Severity::Error),
            "{:?}",
            output.diagnostics
        );
        output
    };
    let [before, after] = [source, &revised].map(compile);
    assert!(
        diff_app_abi(
            before.abi_snapshot.as_ref().unwrap(),
            after.abi_snapshot.as_ref().unwrap(),
            &after.lints,
            "fret.toml"
        )
        .is_empty()
    );
    for (output, right_present) in [(before, true), (after, false)] {
        let bundle = FretBundle::from_fretb(&output.fretb.unwrap(), &Default::default()).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mounted = bundle
            .mount("Main", &mut tree, &mut store, Default::default())
            .unwrap();
        let left = mounted
            .host_slot_in(mounted.named_node("left").unwrap(), "fields")
            .unwrap();
        let right = mounted.host_slot_in(mounted.named_node("right").unwrap(), "fields");
        assert_eq!(right.is_some(), right_present);
        assert_ne!(Some(left), right);
        assert_eq!(
            mounted.host_slots("fields").len(),
            if right_present { 2 } else { 1 }
        );
    }
}

#[test]
fn changing_an_attachment_key_revokes_the_old_attachment_even_with_a_stable_handle() {
    use fret_core::{NodeKind, NodeStyle};
    use fret_data::runtime::FretBundle;

    for handle in ["", " &surface"] {
        let source = format!(
            "@fret(1)\nexport component Main() {{ col {{ host_slot{handle}(key: \"graph\") }} }}\n"
        );
        let before = FretBundle::compile_single_module(&source).unwrap();
        let after =
            FretBundle::compile_single_module(&source.replace("graph", "timeline")).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mounted = before
            .mount("Main", &mut tree, &mut store, Default::default())
            .unwrap();
        let old = mounted.host_slot("graph").unwrap();
        let child = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.append_child(old, child).unwrap();
        mounted
            .reload(&after, "Main", &mut tree, &mut store, Default::default())
            .unwrap();
        let new = mounted.host_slot("timeline").unwrap();
        assert_ne!(old, new);
        assert!(mounted.host_slot("graph").is_none());
        assert!(tree.kind(child).is_none());
        assert!(tree.children(new).is_empty());
        if !handle.is_empty() {
            assert_eq!(mounted.named_node("surface"), Some(new));
        }
    }
}

#[test]
fn self_backed_inout_drives_loop_structure_and_survives_reload() {
    let source = r#"@fret(1)
component Collection(inout rows: List<Int> = state([1])) {
    col &list {
        button &add(value: "Add") { on click => emit write_intent(rows, [1, 2]) }
        for item in rows key item { text(f"{item}") }
    }
}
export component Main() { Collection &collection() }
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = mount(source, &mut tree, &mut store);
    let list = mount.named_node("collection").unwrap();
    let [button, first] = <[NodeId; 2]>::try_from(tree.children(list)).unwrap();
    assert!(tree.trigger(
        button,
        &fret_core::EventKind::Click,
        fret_core::ChangeSource::Programmatic
    ));
    store.publish_frame(&mut tree, [&mut mount]).unwrap();
    let [_, retained, second] = <[NodeId; 3]>::try_from(tree.children(list)).unwrap();
    assert_eq!(retained, first);
    assert_eq!(text(&tree, second), "2");
    reload(
        &source.replace("= state([1])", "= state([99])"),
        &mut tree,
        &mut store,
        &mut mount,
    );
    assert_eq!(tree.children(list), [button, first, second]);
    assert_eq!(text(&tree, first), "1");
    assert_eq!(text(&tree, second), "2");
}

#[test]
fn reload_keeps_consumed_focus_request_and_publishes_retained_part_changes() {
    let source = r#"@fret(1)
extern readonly request: Int
export component Main() {
    col {
        button &first(w: 40dp, h: 24dp, focusable: true) @focus(request: request) as part first
        button &second(w: 40dp, h: 24dp, focusable: true) as part second
    }
}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let request = store.path("request");
    assert!(store.set(request, 0.into()));
    let mut mount = parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(
            &mut tree,
            &mut store,
            "Main",
            MountOptions {
                track_changes: true,
                ..Default::default()
            },
        )
        .unwrap();
    let [first, second] = ["first", "second"].map(|name| mount.named_node(name).unwrap());
    tree.layout(fret_core::layout::LayoutPass::new(
        fret_core::layout::ViewportMetrics::new([100.0, 100.0]),
    ));
    assert!(store.set(request, 1.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.focused(), Some(first));
    assert!(tree.set_focus_in(mount.root(), second));
    mount.take_delta(&mut store);
    let next = source
        .replace("as part first", "as part swapped_first")
        .replace("as part second", "as part swapped_second");
    reload(&next, &mut tree, &mut store, &mut mount);
    assert_eq!(tree.focused(), Some(second));
    assert_eq!(mount.named_node("first"), Some(first));
    assert_eq!(mount.part(first), Some("swapped_first"));
    let delta = mount.take_delta(&mut store);
    assert_eq!(delta.parts_changed.len(), 2);
    assert!(delta.parts_changed.contains(&first) && delta.parts_changed.contains(&second));
    assert!(store.set(request, 2.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.focused(), Some(first));
}

#[test]
fn visual_links_follow_keyed_rows_and_retarget_compatible_nodes_on_reload() {
    let source = r#"@fret(1)
extern readonly rows: List<Int> = "rows"
export component Main() {
    col &list {
        for item in rows key item {
            row {
                frame &source
                frame &alternate
                frame &mark(hit: .none) @visual_from(&source, .open) {
                    when .open { opacity: 0.5 }
                }
            }
        }
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let rows = store.path("rows");
    assert!(store.set(rows, vec![UiValue::I64(1), UiValue::I64(2)].into()));
    let mut mounted = mount(source, &mut tree, &mut store);
    let list = mounted.named_node("list").unwrap();
    let row = tree.children(list)[0];
    let [first, alternate, mark] = tree.children(row).try_into().unwrap();
    let other_mark = tree.children(tree.children(list)[1])[2];
    tree.set_pseudo_state(first, PseudoState::OPEN, true);
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(mark).unwrap().opacity, 0.5);
    assert_eq!(tree.style(other_mark).unwrap().opacity, 1.0);
    assert!(!tree.pseudo_state(mark).contains(PseudoState::OPEN));
    assert_eq!(tree.focus_mode(mark), FocusMode::None);

    let revised = source.replace("@visual_from(&source,", "@visual_from(&alternate,");
    reload(&revised, &mut tree, &mut store, &mut mounted);
    assert_eq!(tree.children(row)[2], mark);
    assert_eq!(tree.style(mark).unwrap().opacity, 1.0);
    tree.set_pseudo_state(first, PseudoState::OPEN, false);
    tree.set_pseudo_state(first, PseudoState::OPEN, true);
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(mark).unwrap().opacity, 1.0);
    tree.set_pseudo_state(alternate, PseudoState::OPEN, true);
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(mark).unwrap().opacity, 0.5);
    assert!(tree.remove_subtree(alternate));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(mark).unwrap().opacity, 1.0);
    mounted.unmount(&mut tree, &mut store);
    assert!(tree.kind(mark).is_none());
}

#[test]
fn visual_from_rejects_skin_attachments_and_non_handle_targets() {
    use fret_data::runtime::FretBundle;

    let invalid = [
        r#"@fret(1)
skin Invalid { @visual_from(&source, .selected) }
export component Main() { row &source(skin: Invalid) }
"#,
        r#"@fret(1)
extern readonly source: String = "source"
export component Main() { row @visual_from(source, .selected) }
"#,
    ];
    for source in invalid {
        assert!(
            FretBundle::compile_single_module(source).is_err(),
            "{source}"
        );
    }
}

#[test]
fn projection_selection_flush_layout_and_extraction_allocate_nothing_after_warmup() {
    use fret_core::{
        layout::{LayoutPass, ViewportMetrics},
        paint::{PaintCache, extract_draw_list},
        text::TextLayoutCache,
    };

    const ROWS: i64 = 10_000;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let rows = store.path("rows");
    assert!(store.set(rows, (0..ROWS).map(UiValue::I64).collect::<Vec<_>>().into()));
    let source = r#"@fret(1)
extern readonly rows: List<Int> = "rows"
export component Main() {
    scroll_view &list(w: 960px, h: 768px) {
        for item in rows key item {
            row &source(w: .fill, h: 20px) {
                frame &fill_bar(w: 1fr, h: 20px, bg: #224466, hit: .none) @visual_from(&source, .selected) {
                    when .selected { bg: #446699 }
                }
            }
        }
    }
}
"#;
    let mut mounted = mount(source, &mut tree, &mut store);
    let root = mounted.root();
    let scroll = mounted.named_node("list").unwrap();
    assert_eq!(tree.children(scroll).len(), ROWS as usize);
    let sources = [11, 12].map(|index| tree.children(scroll)[index]);
    let fills = sources.map(|source| tree.children(source)[0]);
    let mut text_layout = TextLayoutCache::new();
    let mut paint = PaintCache::new();
    let mut list = fret_render::DrawList::new();
    let viewport = ViewportMetrics::new([960.0, 768.0]);
    let mut previous = 0;
    tree.set_pseudo_state(sources[previous], PseudoState::SELECTED, true);
    for frame in 0..20 {
        let next = previous ^ 1;
        let allocations = allocation_counter::measure(|| {
            tree.set_pseudo_state(sources[previous], PseudoState::SELECTED, false);
            tree.set_pseudo_state(sources[next], PseudoState::SELECTED, true);
            mounted.flush(&mut tree, &mut store).unwrap();
            tree.layout(LayoutPass::new(viewport));
            extract_draw_list(&tree, root, &mut text_layout, &mut paint, 1.0, &mut list);
        });
        if frame >= 16 {
            assert_eq!(allocations.count_total, 0, "{allocations:?}");
        }
        assert_eq!(
            tree.style(fills[previous]).unwrap().background,
            Color::from_srgb8(34, 68, 102, 255)
        );
        assert_eq!(
            tree.style(fills[next]).unwrap().background,
            Color::from_srgb8(68, 102, 153, 255)
        );
        assert_eq!(list.commands().len(), 768_usize.div_ceil(20) + 2);
        tree.clear_dirty();
        previous = next;
    }
}

#[test]
fn sibling_loops_keep_distinct_instances_with_equal_keys_when_the_sources_move() {
    let document = |first, second| {
        format!(
            r#"@fret(1)
extern readonly left: List<Int> = "left"
extern readonly right: List<Int> = "right"
component Draft(initial: String) {{
    state note: String = initial
    text(f"{{note}}")
}}
export component Main() {{
    col &lists {{
        {first}
        {second}
    }}
}}
"#
        )
    };
    let left = r#"row &left_group { for item in left key item { Draft &draft(initial: "left") } }"#;
    let right =
        r#"row &right_group { for item in right key item { Draft &draft(initial: "right") } }"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    for name in ["left", "right"] {
        let path = store.path(name);
        assert!(store.set(path, vec![UiValue::I64(7)].into()));
    }
    let mut mounted = mount(&document(left, right), &mut tree, &mut store);
    let lists = mounted.named_node("lists").unwrap();
    let [left_id, right_id]: [NodeId; 2] = tree.children(lists).try_into().unwrap();
    let left_label = tree.children(left_id)[0];
    let right_label = tree.children(right_id)[0];
    assert_ne!(left_label, right_label);
    assert_eq!(
        [text(&tree, left_label), text(&tree, right_label)],
        ["left", "right"]
    );

    let revised = document(
        &right.replace("\"right\"", "\"new right\""),
        &left.replace("\"left\"", "\"new left\""),
    );
    reload(&revised, &mut tree, &mut store, &mut mounted);
    assert_eq!(tree.children(lists), [right_id, left_id]);
    assert_eq!(tree.children(left_id), [left_label]);
    assert_eq!(tree.children(right_id), [right_label]);
    assert_eq!(
        [text(&tree, left_label), text(&tree, right_label)],
        ["left", "right"]
    );
}

#[test]
fn reload_preserves_keyed_editor_when_a_same_header_loop_moves_between_siblings() {
    let document = |right: &str, spare: &str| {
        format!(
            r#"@fret(1)
component Editor() {{
    state note: String = "initial"
    text_input(value <=> note using .enter)
}}
export component Main() {{
    col &columns {{
        row &right {{ {right} }}
        row &left {{ for item in [7] key item {{ Editor() }} }}
        row &spare {{ {spare} }}
    }}
}}
"#
        )
    };
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mounted = mount(&document("", ""), &mut tree, &mut store);
    let [left, right, spare] =
        ["left", "right", "spare"].map(|name| mounted.named_node(name).unwrap());
    let editor = tree.children(left)[0];
    let note = mounted.write_binding(editor, "value").unwrap().path;
    assert!(store.set(note, "saved".into()));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert!(tree.set_focus_in(mounted.root(), editor));
    for event in [
        InputEvent::TextCommit(" draft".into()),
        InputEvent::ImePreedit {
            text: "入力".into(),
            selection_utf16: None,
        },
    ] {
        assert!(
            tree.dispatch(mounted.root(), event, Default::default())
                .consumed
        );
    }
    let draft = tree.text_edit(editor).unwrap().draft().to_owned();
    assert_eq!(draft, "saved draft入力");
    let marked = tree.marked_range_utf16(editor).unwrap();

    let sibling_loop = "for item in [7] key item { Editor() }";
    for (right_loop, spare_loop) in [(sibling_loop, ""), ("", sibling_loop), ("", "")] {
        reload(
            &document(right_loop, spare_loop),
            &mut tree,
            &mut store,
            &mut mounted,
        );
        assert_eq!(
            tree.children(right).len(),
            usize::from(!right_loop.is_empty())
        );
        assert_eq!(
            tree.children(spare).len(),
            usize::from(!spare_loop.is_empty())
        );
        assert_eq!(tree.children(left), [editor]);
        assert_eq!(mounted.write_binding(editor, "value").unwrap().path, note);
        assert_eq!(store.get(note), Some(&"saved".into()));
        assert_eq!(tree.text_edit(editor).unwrap().draft(), draft);
        assert_eq!(tree.focused(), Some(editor));
        assert_eq!(tree.marked_range_utf16(editor), Some(marked));
    }
}

#[test]
fn reload_keeps_same_parent_loop_occurrences_distinct_after_earlier_rom_edits() {
    let source = r#"@fret(1)
extern readonly show_first: Bool = "show_first"
component Editor(initial: String) {
    state note: String = initial
    text_input(value <=> note using .enter)
}
export component Main() {
    col &panel {
        if show_first { for item in [7] key item { Editor(initial: "first") } }
        for item in [7] key item { Editor(initial: "second") }
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let show_first = store.path("show_first");
    assert!(store.set(show_first, true.into()));
    let mut mounted = mount(source, &mut tree, &mut store);
    let panel = mounted.named_node("panel").unwrap();
    let [first, second]: [NodeId; 2] = tree.children(panel).try_into().unwrap();
    let paths = [first, second].map(|id| mounted.write_binding(id, "value").unwrap().path);
    assert_ne!(paths[0], paths[1]);
    for (path, value) in paths.into_iter().zip(["edited first", "edited second"]) {
        assert!(store.set(path, value.into()));
    }
    mounted.flush(&mut tree, &mut store).unwrap();

    let revised = source.replace(
        "col &panel {",
        "col &panel {\n        text &caption(\"Caption\")",
    );
    reload(&revised, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        tree.children(panel),
        [mounted.named_node("caption").unwrap(), first, second]
    );
    for (node, (path, value)) in [first, second]
        .into_iter()
        .zip(paths.into_iter().zip(["edited first", "edited second"]))
    {
        assert_eq!(mounted.write_binding(node, "value").unwrap().path, path);
        assert_eq!(store.get(path), Some(&value.into()));
        assert_eq!(text(&tree, node), value);
    }

    assert!(store.set(show_first, false.into()));
    reload(source, &mut tree, &mut store, &mut mounted);
    assert_eq!(tree.children(panel), [second]);
    assert_eq!(
        mounted.write_binding(second, "value").unwrap().path,
        paths[1]
    );
    assert_eq!(store.get(paths[1]), Some(&"edited second".into()));
}

#[test]
fn changed_same_parent_loop_groups_never_reuse_a_sibling_editor() {
    let document = |rows: &[&str]| {
        let loops = rows
            .iter()
            .map(|name| format!("for item in [7] key item {{ Editor(initial: \"{name}\") }}\n"))
            .collect::<String>();
        format!(
            r#"@fret(1)
component Editor(initial: String) {{
    state note: String = initial
    text_input(value <=> note using .enter)
}}
export component Main() {{ col &panel {{ {loops} }} }}
"#
        )
    };
    for next in [
        &["second"][..],
        &["inserted", "first", "second"],
        &["second", "first"],
    ] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut mounted = mount(&document(&["first", "second"]), &mut tree, &mut store);
        let root = mounted.root();
        let panel = mounted.named_node("panel").unwrap();
        let [first, second]: [NodeId; 2] = tree.children(panel).try_into().unwrap();
        let paths =
            [first, second].map(|editor| mounted.write_binding(editor, "value").unwrap().path);
        assert_ne!(paths[0], paths[1]);
        for (path, value) in paths.into_iter().zip(["saved first", "saved second"]) {
            assert!(store.set(path, value.into()));
        }
        mounted.flush(&mut tree, &mut store).unwrap();
        assert!(tree.set_focus_in(root, first));
        for event in [
            InputEvent::TextCommit(" draft".into()),
            InputEvent::ImePreedit {
                text: "入力".into(),
                selection_utf16: None,
            },
        ] {
            assert!(tree.dispatch(root, event, Default::default()).consumed);
        }
        assert_eq!(
            tree.text_edit(first).unwrap().draft(),
            "saved first draft入力"
        );
        assert!(tree.marked_range_utf16(first).is_some());
        assert_eq!(tree.text_edit(second).unwrap().draft(), "saved second");
        assert_eq!(tree.marked_range_utf16(second), None);

        reload(&document(next), &mut tree, &mut store, &mut mounted);
        assert_eq!(mounted.named_node("panel"), Some(panel));
        assert_eq!(tree.children(panel).len(), next.len());
        assert!(!tree.children(panel).contains(&first));
        assert!(!tree.children(panel).contains(&second));
        assert_eq!(tree.focused(), None);
        for (&editor, &initial) in tree.children(panel).iter().zip(next) {
            let path = mounted.write_binding(editor, "value").unwrap().path;
            assert_eq!(store.get(path), Some(&initial.into()));
            assert_eq!(tree.text_edit(editor).unwrap().draft(), initial);
            assert_eq!(tree.marked_range_utf16(editor), None);
        }
    }
}

#[test]
fn token_only_entry_mounts_without_visual_nodes() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = mount(
        r#"@fret(1)
tokens Palette as palette { tint: Color = #112233 }
export component Main() {}
"#,
        &mut tree,
        &mut store,
    );
    assert!(tree.children(mount.root()).is_empty());
}

#[test]
fn projected_nodes_use_the_callers_state() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mounted = mount(
        r#"@fret(1)
component Shell() {
    state name: String = "Shell"
    col &shell {
        text(name)
        slot content { text("fallback") }
    }
}
export component Main() {
    state name: String = "Draft"
    Shell &shell_call() { fill content { text(name) } }
}
"#,
        &mut tree,
        &mut store,
    );
    let shell = mounted.named_node("shell_call").unwrap();
    let [owned, projected] = tree.children(shell).try_into().unwrap();
    assert_eq!(text(&tree, owned), "Shell");
    assert_eq!(text(&tree, projected), "Draft");
}

#[test]
fn reloading_style_in_an_instance_keeps_the_unkeyed_editor_draft_and_ime() {
    let source = r#"@fret(1)
skin Draft { bg: #4488cc; color: #ffffff }
component Editor() {
    state note: String = "start"
    text_input(value <=> note using .enter, skin: Draft)
}
export component Main() { Editor() }
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(
            &mut tree,
            &mut store,
            "Main",
            MountOptions {
                track_changes: true,
                ..Default::default()
            },
        )
        .unwrap();
    let root = mount.root();
    let input = tree.children(root)[0];
    let note = mount.write_binding(input, "value").unwrap().path;
    assert!(store.set(note, "saved".into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(text(&tree, input), "saved");
    assert!(tree.set_focus_in(root, input));
    for event in [
        InputEvent::TextCommit(" draft".into()),
        InputEvent::ImePreedit {
            text: "入力".into(),
            selection_utf16: None,
        },
    ] {
        assert!(tree.dispatch(root, event, Default::default()).consumed);
    }
    let draft = tree.text_edit(input).unwrap().draft().to_owned();
    let marked = tree.marked_range_utf16(input);
    assert!(marked.is_some());
    mount.take_delta(&mut store);

    reload(
        &source.replace("#4488cc", "#ff0033"),
        &mut tree,
        &mut store,
        &mut mount,
    );
    assert_eq!(tree.children(root), [input]);
    assert_eq!(tree.focused(), Some(input));
    assert_eq!(tree.text_edit(input).unwrap().draft(), draft);
    assert_eq!(tree.marked_range_utf16(input), marked);
    assert!(mount.take_delta(&mut store).sessions_reset.is_empty());
    let note = mount.write_binding(input, "value").unwrap().path;
    assert_eq!(store.get(note), Some(&"saved".into()));
    let style = tree.style(input).unwrap();
    assert_eq!(style.background, Color::from_srgb8(255, 0, 51, 255));
    assert_eq!(style.text_color, Color::WHITE);
}

#[test]
fn reload_reinitializes_only_the_state_whose_type_changed() {
    let document = |changed, compatible| {
        format!(
            r#"@fret(1)
export component Main() {{
    state changed: {changed}
    state compatible: String = "{compatible}"
    out kept: String = compatible
    text &label(f"{{changed}} {{compatible}}")
}}
"#
        )
    };
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mounted = mount(&document("Int = 17", "keep"), &mut tree, &mut store);
    let label = mounted.named_node("label").unwrap();
    assert_eq!(text(&tree, label), "17 keep");
    reload(
        &document("String = \"default\"", "new"),
        &mut tree,
        &mut store,
        &mut mounted,
    );
    assert_eq!(mounted.named_node("label"), Some(label));
    assert_eq!(text(&tree, label), "default keep");
    assert_eq!(mounted.named_output("kept"), Some(&"keep".into()));
}

#[test]
fn reload_uses_live_externs_for_new_state_and_preserves_existing_state() {
    let source = r#"@fret(1)
extern readonly seed: Int = "seed"
export component Main() {
    state initial: Int = seed + 1
    out old: Int = initial
    text &label(f"{initial}")
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let seed = store.key::<i64>("seed");
    assert!(store.set_typed(seed, 10));
    let mut mounted = mount(source, &mut tree, &mut store);
    let label = mounted.named_node("label").unwrap();
    assert_eq!(mounted.named_output("old"), Some(&11_i64.into()));
    assert!(store.set_typed(seed, 20));
    reload(source, &mut tree, &mut store, &mut mounted);
    assert_eq!(mounted.named_output("old"), Some(&11_i64.into()));

    let revised = source.replace("    out old: Int = initial", "    state added: Int = seed + 4\n    out old: Int = initial\n    out new_value: Int = added");
    reload(&revised, &mut tree, &mut store, &mut mounted);
    assert_eq!(mounted.named_node("label"), Some(label));
    assert_eq!(text(&tree, label), "11");
    assert_eq!(mounted.named_output("old"), Some(&11_i64.into()));
    assert_eq!(mounted.named_output("new_value"), Some(&24_i64.into()));
}

#[test]
fn reload_keeps_compatible_secret_instance_state_private() {
    let source = r#"@fret(1)
export component Main() {
    state credential: String = "initial"
    text_input &editor(value <=> credential, secret: true, w: 120px, h: 32px)
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mounted = mount(source, &mut tree, &mut store);
    let editor = mounted.named_node("editor").unwrap();
    let binding = mounted.node_write_binding(editor, "value").unwrap();
    assert_eq!(store.privacy(binding.path), Some(PathPrivacy::Secret));
    assert_eq!(store.public_value(binding.path), None);
    assert!(store.set_secret_str(binding.path, "revised-secret"));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "revised-secret");
    reload(
        &source.replace("120px", "140px"),
        &mut tree,
        &mut store,
        &mut mounted,
    );
    assert_eq!(mounted.named_node("editor"), Some(editor));
    assert!(
        tree.semantic_flags(editor)
            .contains(fret_core::semantics::SemanticsFlags::SECRET)
    );
    let reloaded = mounted.node_write_binding(editor, "value").unwrap();
    assert_eq!(reloaded.path, binding.path);
    assert_eq!(store.privacy(reloaded.path), Some(PathPrivacy::Secret));
    assert_eq!(store.public_value(reloaded.path), None);
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "revised-secret");
    assert!(!format!("{mounted:?}").contains("revised-secret"));
}

#[test]
fn remount_reinitializes_only_the_selected_mount() {
    let source = r#"@fret(1)
extern readonly seed: Int = "seed"
export component Main() {
    state amount: Int = seed
    out count: Int = amount
    text &label(f"{amount}")
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let seed = store.key::<i64>("seed");
    assert!(store.set_typed(seed, 3));
    let mut selected = mount(source, &mut tree, &mut store);
    assert!(store.set_typed(seed, 5));
    let peer = mount(source, &mut tree, &mut store);
    let peer_label = peer.named_node("label").unwrap();
    let selected_label = selected.named_node("label").unwrap();
    assert_eq!(selected.named_output("count"), Some(&3_i64.into()));
    assert_eq!(peer.named_output("count"), Some(&5_i64.into()));

    assert!(store.set_typed(seed, 7));
    let host_revision = store.revision(seed.id());
    selected.unmount(&mut tree, &mut store);
    let mounted = mount(source, &mut tree, &mut store);
    assert!(tree.kind(selected_label).is_none());
    assert_eq!(mounted.named_output("count"), Some(&7_i64.into()));
    assert_eq!(text(&tree, peer_label), "5");
    assert_eq!(peer.named_output("count"), Some(&5_i64.into()));
    assert_eq!(store.revision(seed.id()), host_revision);
    assert_eq!(store.get_typed(seed), Some(7));
}
