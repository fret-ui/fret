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
component Editor(inout text_value: String = "Initial") {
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
    let paths = [draft, backing].map(|node| mount.node_write_binding(node, "value").unwrap().path);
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
        assert_eq!(mount.node_write_binding(node, "value").unwrap().path, path);
        assert_eq!(store.public_value(path), Some(&UiValue::from(text)));
    }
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
        tree.surface_wake_demand(mount.root(), 350_000_000).demand,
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
        tree.surface_wake_demand(mount.root(), 700_000_000).demand,
        WakeDemand::Parked
    );
}

#[test]
fn streaming_reload_does_not_swallow_restart_impulses() {
    let source = r#"@fret(1)
extern sequence: Int
keyframes pulse { from { opacity: 0 } to { opacity: 1 } }
export component Main() {
    col {
        frame &target(w: 30px, h: 20px)
            @animation(track: "pulse", frames: pulse, duration: 100ms, curve: .linear, restart: sequence)
        text("Prose")
    }
}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = [store.path("sequence")];
    assert!(store.set(paths[0], UiValue::I64(0)));
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = FretBundle::compile_single_module(source)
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
        tree.surface_wake_demand(mount.root(), 250_000_000).demand,
        WakeDemand::Parked
    );
}
