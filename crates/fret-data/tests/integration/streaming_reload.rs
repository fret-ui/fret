use fret_compiler::streaming::StreamingCompiler;
use fret_core::{InputEvent, NodeId, UiTree, WakeDemand};
use fret_data::{
    DataStore, UiValue,
    patch::ReloadDecision,
    runtime::{BundleMountOptions, FretBundle},
};

fn snapshot(compiler: &mut StreamingCompiler<'_>, chunk: &str) -> FretBundle {
    let outcome = compiler.push_chunk(chunk);
    assert!(
        !outcome.progress.used_fallback_snapshot,
        "{:?}",
        outcome.progress
    );
    let output = outcome
        .output
        .unwrap_or_else(|| panic!("{:?}", outcome.progress));
    FretBundle::from_fretb(output.fretb.as_deref().unwrap(), &Default::default()).unwrap()
}

#[test]
fn streaming_text_and_late_node_props_keep_the_original_occupant() {
    let mut compiler = StreamingCompiler::new();
    let initial = snapshot(
        &mut compiler,
        r#"@fret(1)
export component Main() {
    col &body {
        text("City"#,
    );
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let options = BundleMountOptions::default();
    let mut mount = initial
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let body = mount.named_node("body").unwrap();
    let [prose] = tree.children(body) else {
        panic!("expected a text leaf")
    };
    let prose = *prose;
    let occupant = tree.occupant_id(prose).unwrap();

    for (chunk, expected) in [
        (" comparison", "City comparison"),
        (" for 東京", "City comparison for 東京"),
    ] {
        let next = snapshot(&mut compiler, chunk);
        mount
            .reload_streaming(&next, "Main", &mut tree, &mut store, options)
            .unwrap();
        assert!(occupant.is_live_in(&tree));
        assert_eq!(tree.children(body), &[prose]);
        assert_eq!(tree.text_content(prose).unwrap().as_str(), expected);
    }

    let next = snapshot(
        &mut compiler,
        "\", key: \"prose\")\nframe &card { text(\"Details\") }\n} }",
    );
    let impact = mount
        .reload_streaming_with_impact(&next, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert!(compiler.finish().fretb.is_some());
    assert!(occupant.is_live_in(&tree));
    assert_eq!(tree.key(prose), Some("prose"));
    let card = mount.named_node("card").unwrap();
    assert_eq!(tree.children(body), &[prose, card]);
    assert!(impact.entering.contains(&card));
    assert!(impact.survivors.iter().any(|entry| entry.previous == prose
        && entry.current == Some(prose)
        && entry.decision == ReloadDecision::Preserve));
}

#[test]
fn progressive_body_growth_keeps_anonymous_component_state_and_backing_paths() {
    let initial = r#"@fret(1)
component Editor(inout text_value: String = state("Initial")) {
    state draft: String = "Draft"
    col {
        text_input(value <=> draft)
        text_input(value <=>? text_value)
    }
}
export component Main() {
    col &body {
        col { text("Prose") }
        Editor()
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let options = BundleMountOptions::default();
    let mut mount = FretBundle::compile_single_module(initial)
        .unwrap()
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let body = mount.named_node("body").unwrap();
    let editor = tree.children(body)[1];
    let [draft, backing] = <[NodeId; 2]>::try_from(tree.children(editor)).unwrap();
    let nodes = [editor, draft, backing].map(|node| tree.occupant_id(node).unwrap());
    let paths =
        [draft, backing].map(|node| mount.node_write_binding(node, "value").unwrap().path());
    for (path, text) in paths
        .into_iter()
        .zip(["Edited local state", "Edited backing slot"])
    {
        assert!(store.set(path, text.into()));
    }
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.set_focus_in(mount.root(), draft));
    assert!(
        tree.dispatch(
            mount.root(),
            InputEvent::ImePreedit {
                text: "候補".into(),
                selection_utf16: None,
            },
            Default::default()
        )
        .consumed
    );
    let mark = tree.marked_range_utf16(draft).unwrap();

    let next = initial
        .replace(
            "col { text(\"Prose\") }",
            "col { text(\"Prose grows\"); row { text(\"More\") } }",
        )
        .replace(
            "text_input(value <=> draft)",
            "text_input(value <=> draft, a11y_label: \"Draft\")",
        )
        .replace(
            "text_input(value <=>? text_value)",
            "text_input(value <=>? text_value)\n        text(\"New help\")",
        )
        .replace("Editor()\n", "Editor()\n        text(\"New section\")\n");
    let next = FretBundle::compile_single_module(&next).unwrap();
    mount
        .reload_streaming(&next, "Main", &mut tree, &mut store, options)
        .unwrap();

    assert!(nodes.iter().all(|occupant| occupant.is_live_in(&tree)));
    assert_eq!(tree.children(body)[1], editor);
    assert_eq!(&tree.children(editor)[..2], &[draft, backing]);
    assert_eq!(tree.children(editor).len(), 3);
    assert_eq!(tree.focused(), Some(draft));
    assert_eq!(tree.marked_range_utf16(draft), Some(mark));
    for ((node, path), text) in [draft, backing]
        .into_iter()
        .zip(paths)
        .zip(["Edited local state", "Edited backing slot"])
    {
        assert_eq!(
            mount.node_write_binding(node, "value").unwrap().path(),
            path
        );
        assert_eq!(store.public_value(path), Some(&UiValue::from(text)));
    }
}

#[test]
fn appending_a_same_source_loop_keeps_the_first_editing_session() {
    let mut compiler = StreamingCompiler::new();
    let first = snapshot(
        &mut compiler,
        r#"@fret(1)
component Editor(initial: String) {
    state note: String = initial
    text_input(value <=> note using .enter)
}
export component Main() {
    col &panel {
        for item in [7] key item { Editor(initial: "first") }
"#,
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let options = BundleMountOptions::default();
    let mut mount = first.mount("Main", &mut tree, &mut store, options).unwrap();
    let panel = mount.named_node("panel").unwrap();
    let editor = tree.children(panel)[0];
    let occupant = tree.occupant_id(editor).unwrap();
    let path = mount.node_write_binding(editor, "value").unwrap().path();
    assert!(store.set(path, "saved".into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.set_focus_in(mount.root(), editor));
    for event in [
        InputEvent::TextCommit(" draft".into()),
        InputEvent::ImePreedit {
            text: "入力".into(),
            selection_utf16: None,
        },
    ] {
        assert!(
            tree.dispatch(mount.root(), event, Default::default())
                .consumed
        );
    }
    let mark = tree.marked_range_utf16(editor).unwrap();
    let ime_epoch = tree.text_ime_epoch(editor);
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "saved draft入力");

    let next = snapshot(
        &mut compiler,
        r#"        for item in [7] key item { Editor(initial: "second") }
    }
}
"#,
    );
    mount
        .reload_streaming(&next, "Main", &mut tree, &mut store, options)
        .unwrap();

    let [first, second] = <[NodeId; 2]>::try_from(tree.children(panel)).unwrap();
    assert_eq!(first, editor);
    assert!(occupant.is_live_in(&tree));
    assert_eq!(
        mount.node_write_binding(first, "value").unwrap().path(),
        path
    );
    assert_eq!(store.public_value(path), Some(&UiValue::from("saved")));
    assert_eq!(tree.focused(), Some(first));
    assert_eq!(tree.marked_range_utf16(first), Some(mark));
    assert_eq!(tree.text_ime_epoch(first), ime_epoch);
    assert_eq!(tree.text_edit(first).unwrap().draft(), "saved draft入力");
    assert_eq!(tree.text_edit(second).unwrap().draft(), "second");
    assert_eq!(tree.marked_range_utf16(second), None);
}

#[test]
fn streaming_reload_keeps_a_pending_virtual_row_reveal() {
    use std::{ops::Range, sync::Arc};

    use fret_core::layout::{LayoutPass, ViewportMetrics};
    use fret_data::{
        ValueKey,
        patch::{
            VirtualAdapterError, VirtualAdapters, VirtualAxis, VirtualAxisSize, VirtualAxisWindow,
            VirtualKeyOracle, VirtualRevision, VirtualWindowItem, VirtualWindowSnapshot,
        },
    };

    const COUNT: usize = 100;
    #[derive(Debug)]
    struct RowKeys(VirtualRevision);

    impl VirtualKeyOracle for RowKeys {
        fn revision(&self) -> VirtualRevision {
            self.0
        }

        fn key_at(
            &self,
            revision: VirtualRevision,
            axis: VirtualAxis,
            index: usize,
        ) -> Result<Option<ValueKey>, VirtualAdapterError> {
            assert_eq!((revision, axis), (self.0, VirtualAxis::Row));
            Ok((index < COUNT).then_some(ValueKey::I64(index as i64)))
        }

        fn index_of(
            &self,
            revision: VirtualRevision,
            axis: VirtualAxis,
            key: &ValueKey,
        ) -> Result<Option<usize>, VirtualAdapterError> {
            assert_eq!((revision, axis), (self.0, VirtualAxis::Row));
            Ok(match key {
                ValueKey::I64(key) => usize::try_from(*key).ok().filter(|&row| row < COUNT),
                _ => None,
            })
        }
    }

    let snapshot = |revision, visible: Range<usize>, height| {
        let revision = VirtualRevision {
            generation: 1,
            revision,
        };
        VirtualWindowSnapshot::new(
            revision,
            Arc::new(RowKeys(revision)),
            VirtualAxisWindow {
                count: COUNT,
                visible: visible.clone(),
                sticky: Vec::new(),
                pinned: Vec::new(),
                sizes: VirtualAxisSize::Fixed(height),
            },
            None,
            visible.map(|row| VirtualWindowItem {
                row,
                column: None,
                value: (row as i64).into(),
                fields: Vec::new(),
            }),
        )
        .unwrap()
    };
    let source = r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
component Panel() {
    scroll_view(w: 100px, h: 40px, ensure_visible_key: 80) {
        for item in @virtual(rows, capacity: 2, overscan: 0) { text(f"{item}") }
    }
}
export component Main() {
    col &body {
        col { text("Prose") }
        Panel()
    }
}
"#;
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(1, 0..2, 20.0)).unwrap();
    let options = BundleMountOptions::default().with_virtual_adapters(&adapters);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let body = mount.named_node("body").unwrap();
    let list = tree.children(body)[1];
    let occupant = tree.occupant_id(list).unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([120.0, 100.0]));
    tree.layout(layout());
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.scroll_offset_f64(list), [0.0, 1580.0]);

    let revised = source.replace("text(\"Prose\")", "text(\"Prose\"); text(\"More\")");
    mount
        .reload_streaming(
            &FretBundle::compile_single_module(&revised).unwrap(),
            "Main",
            &mut tree,
            &mut store,
            options,
        )
        .unwrap();
    assert_eq!(tree.children(body)[1], list);
    assert!(occupant.is_live_in(&tree));
    tree.layout(layout());
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.scroll_offset_f64(list), [0.0, 1580.0]);

    mount
        .set_virtual_adapter(&mut tree, &mut store, "rows", snapshot(2, 79..81, 21.0))
        .unwrap();
    for _ in 0..2 {
        tree.layout(layout());
        mount.flush(&mut tree, &mut store).unwrap();
    }
    assert_eq!(tree.scroll_offset_f64(list), [0.0, 1661.0]);
    let row = tree.children(list)[1];
    assert_eq!(tree.text_content(row).unwrap().as_str(), "80");
    let row = tree.visual_bounds(row).unwrap();
    let viewport = tree.scroll_viewport_rect(list).unwrap();
    assert_eq!(row.y + row.height, viewport.y + viewport.height);
}

#[test]
fn streaming_entrances_finish_once_and_new_nodes_animate() {
    let mut compiler = StreamingCompiler::new();
    let initial = snapshot(
        &mut compiler,
        r#"@fret(1)
keyframes entrance { from { opacity: 0 } to { opacity: 1 } }
export component Main() {
    col {
        frame &first(w: 30px, h: 20px)
            @animation(track: "in", frames: entrance, duration: 200ms, curve: .linear, phase: .enter)
        frame &already_mounted(w: 30px, h: 20px)"#,
    );
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let options = BundleMountOptions::default();
    let mut mount = initial
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let first = mount.named_node("first").unwrap();
    let already_mounted = mount.named_node("already_mounted").unwrap();
    assert!(tree.tick_animations(0.1));
    assert_eq!(tree.style(first).unwrap().opacity, 0.5);

    let next = snapshot(
        &mut compiler,
        r#"
            @animation(track: "late", frames: entrance, duration: 1s, phase: .enter)
        frame &new(w: 30px, h: 20px)
            @animation(track: "in", frames: entrance, duration: 200ms, curve: .linear, phase: .enter)
"#,
    );
    mount
        .reload_streaming(&next, "Main", &mut tree, &mut store, options)
        .unwrap();
    let new = mount.named_node("new").unwrap();
    assert_eq!(mount.named_node("first"), Some(first));
    assert_eq!(tree.style(first).unwrap().opacity, 0.5);
    assert_eq!(tree.style(new).unwrap().opacity, 0.0);
    assert!(!tree.animation_running(already_mounted));
    assert!(tree.animation_running(new));
    assert!(tree.tick_animations(0.15));
    assert!(!tree.animation_running(first));
    assert_eq!(tree.style(new).unwrap().opacity, 0.75);

    let final_image = snapshot(&mut compiler, "text(\"Done\") } }");
    mount
        .reload_streaming(&final_image, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert!(!tree.animation_running(first));
    assert!(!tree.animation_running(already_mounted));
    assert_eq!(tree.style(new).unwrap().opacity, 0.75);
    let _ = tree.tick_animations(0.1);
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(!tree.animation_running(new));
    assert_eq!(
        tree.surface_wake_demand(mount.root(), 350_000_000).demand(),
        WakeDemand::Parked
    );
}

#[test]
fn streaming_presentation_changes_keep_enter_playheads_but_apply_normal_animations() {
    let source = r#"@fret(1)
keyframes entrance { from { opacity: 0 } to { opacity: 1 } }
export component Main() {
    col {
        frame &entering(w: 30px, h: 20px)
            @animation(track: "in", frames: entrance, duration: 200ms, curve: .linear, phase: .enter)
        frame &normal(w: 30px, h: 20px)
            @animation(track: "pulse", frames: entrance, duration: 200ms, curve: .linear)
    }
}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let options = BundleMountOptions::default();
    let mut mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let entering = mount.named_node("entering").unwrap();
    let normal = mount.named_node("normal").unwrap();
    let _ = tree.tick_animations(0.1);
    assert_eq!(tree.style(entering).unwrap().opacity, 0.5);
    assert_eq!(tree.style(normal).unwrap().opacity, 0.5);
    let generation = mount.structure_generation();
    let next = FretBundle::compile_single_module(
        &source.replace("from { opacity: 0 }", "from { opacity: 0.25 }"),
    )
    .unwrap();
    mount
        .reload_streaming(&next, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(mount.structure_generation(), generation);
    assert_eq!(tree.style(entering).unwrap().opacity, 0.5);
    assert_eq!(tree.style(normal).unwrap().opacity, 0.25);
    let _ = tree.tick_animations(0.125);
    assert!(!tree.animation_running(entering));
    assert_eq!(tree.style(normal).unwrap().opacity, 0.71875);
    mount
        .reload_streaming(&next, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert!(!tree.animation_running(entering));
    let _ = tree.tick_animations(0.5);
    assert_eq!(
        tree.surface_wake_demand(mount.root(), 700_000_000).demand(),
        WakeDemand::Parked
    );
}

#[test]
fn streaming_reload_does_not_swallow_restart_impulses() {
    check_streaming_restart_impulses("");
    check_streaming_restart_impulses(", phase: .enter");
}

fn check_streaming_restart_impulses(phase: &str) {
    let source = r#"@fret(1)
extern sequence: Int
keyframes pulse { from { opacity: 0 } to { opacity: 1 } }
export component Main() {
    col {
        frame &target(w: 30px, h: 20px)
            @animation(track: "pulse", frames: pulse, duration: 100ms, curve: .linear, restart: sequence/* phase */)
        text("Prose")
    }
}
"#
    .replace("/* phase */", phase);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = [store.path("sequence")];
    assert!(store.set(paths[0], UiValue::I64(0)));
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = FretBundle::compile_single_module(&source)
        .unwrap()
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let target = mount.named_node("target").unwrap();
    assert!(!tree.animation_running(target));
    let mut opacity = 0.0;
    for sequence in 1..=3 {
        assert!(store.set(paths[0], UiValue::I64(sequence)));
        let next = FretBundle::compile_single_module(
            &source.replace("Prose", &format!("Prose {sequence}")),
        )
        .unwrap();
        mount
            .reload_streaming(&next, "Main", &mut tree, &mut store, options)
            .unwrap();
        assert_eq!(mount.named_node("target"), Some(target));
        assert!(tree.animation_running(target));
        assert_eq!(tree.style(target).unwrap().opacity, opacity);
        let _ = tree.tick_animations(0.05);
        opacity = (opacity + 1.0) * 0.5;
        assert_eq!(tree.style(target).unwrap().opacity, opacity);
        assert!(tree.animation_running(target));
    }
    let _ = tree.tick_animations(0.1);
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(!tree.animation_running(target));
    assert_eq!(
        tree.surface_wake_demand(mount.root(), 250_000_000).demand(),
        WakeDemand::Parked
    );
}
