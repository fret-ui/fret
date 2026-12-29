//! Exercise the production compiler and loader with nominal wire rows.
use fret_base::{BaseRuntime, CONTROL_TAGS, MountedParts};
use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package_with_host_tags};
use fret_core::{
    InputEvent, PointerButton, PointerId, UiTree,
    input::{CaptureRequest, PointerCapture},
};
use fret_data::{
    DataStore, WireAttachment,
    patch::{CompiledModule, MountOptions},
    runtime::{BundleMountOptions, FretBundle},
};

fn wired() -> FretBundle {
    let source = r#"@fret(1)
component Card() {
    col { frame &surface(key: "visual") as export part panel: Skin<Paint> }
}
component Badge() {
    col { frame &surface(key: "decoy") as export part trigger: Skin<Paint> }
}
export component Main(){
    col {
        base_button(key: "unwired") {
            row(key: "visual_trigger") as export part trigger: Skin<Paint>
        }
        tabs &outer(key: "outer", default_value: "a") {
            row &a(key: "a") @wire(headless::Tabs::Tab)
            col &pane(key: "p", item_key: "a") @wire(headless::Tabs::Panel) {
                Card()
                tabs &inner(key: "inner", default_value: "b") {
                    row &b(key: "b") @wire(headless::Tabs::Tab)
                    col &page(key: "q", item_key: "b") @wire(headless::Tabs::Panel)
                }
            }
        }
        menu &popup(key: "popup") {
            row &toggle(key: "toggle", display: .contents) @wire(headless::Menu::Trigger) { button &action(key: "action", value: "Open") }
            col &body(key: "body") @wire(headless::Menu::Content) { Badge() }
        }
    }
}
"#;
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname='app'\nversion='1.0.0'\nrole='app'\nentry='src/main.fret'\n",
    );
    fs.insert_text("src/main.fret", source);
    let names: Vec<_> = CONTROL_TAGS.iter().map(|s| s.tag).collect();
    let options = CompileOptions::default();
    let out = compile_package_with_host_tags(&fs, "", None, &options, &names);
    let bytes = out.fretb.unwrap_or_else(|| panic!("{:?}", out.diagnostics));
    let mut rows = Vec::new();
    for node in &out.node_sources {
        let (controller, role) = match node.handle.as_deref() {
            Some("a" | "b") => (26, 2),
            Some("pane" | "page") => (26, 3),
            Some("toggle") => (27, 1),
            Some("body") => (27, 3),
            _ => continue,
        };
        rows.push((
            node.owner,
            node.record,
            WireAttachment::from_present(controller, role).unwrap(),
        ));
    }
    rows.sort_unstable();
    assert_eq!(rows.len(), 6);
    let bundle = FretBundle::from_fretb(&bytes, &options.mount_profile).unwrap();
    for (owner, record, wire) in rows {
        assert!(
            bundle
                .wire_attachments()
                .iter()
                .any(|row| row.owner_id == owner && row.record_index == record && row.wire == wire)
        );
    }
    bundle
}

#[test]
fn nominal_roles_isolate_visual_exports_and_nested_controllers() {
    let bundle = wired();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let program = CompiledModule::from_verified_bundle(bundle.clone(), CONTROL_TAGS).unwrap();
    let mut mount = program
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
    let mut base = BaseRuntime::default();
    base.attach(&mut tree, &mut store, &mount).unwrap();
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    let id = |name| tree.find_by_key(mount.root(), name).unwrap();
    assert_eq!(
        tree.control_semantics(id("action"))
            .and_then(|s| s.has_popup),
        Some(fret_core::semantics::HasPopup::Menu)
    );
    let parts = MountedParts::new(&tree, &mount, id("outer"), &CONTROL_TAGS[25]);
    let panel = WireAttachment::from_present(26, 3).unwrap();
    assert!(parts.wire_nodes(&mount, panel).eq([id("p")]));
    assert_eq!(mount.wire_owner(id("q")), Some(id("inner")));
    assert_eq!(mount.part(id("visual")), Some("panel"));
    assert_eq!(mount.part(id("visual_trigger")), Some("trigger"));
    assert_eq!(mount.controller_part(id("visual_trigger")), None);
    assert_eq!(mount.wire_attachment(id("visual_trigger")), None);
    assert!(base.part_owner(id("visual_trigger")).is_none());
    assert_eq!(mount.controller_part(id("visual")), None);
    assert_eq!(mount.controller_part(id("decoy")), None);
    assert!(base.part_owner(id("visual")).is_none());
    assert!(base.part_owner(id("decoy")).is_none());
    assert_ne!(
        base.part_owner(id("p")).unwrap().control,
        base.part_owner(id("q")).unwrap().control
    );
    assert_eq!(base.part_owner(id("toggle")).unwrap().part.0, "trigger");
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_tags(CONTROL_TAGS),
        )
        .unwrap();
    let mut base = BaseRuntime::default();
    base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    let id = |name| tree.find_by_key(mount.root(), name).unwrap();
    assert_eq!(mount.wire_attachment(id("p")), Some(panel));
    assert_eq!(base.part_owner(id("toggle")).unwrap().part.0, "trigger");
    assert!(base.part_owner(id("visual")).is_none());
}

#[test]
fn clearing_mounted_parts_detaches_all_wire_queries() {
    let bundle = wired();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let program = CompiledModule::from_verified_bundle(bundle, CONTROL_TAGS).unwrap();
    let mount = program
        .mount(&mut tree, &mut store, "Main", MountOptions::default())
        .unwrap();
    let root = tree.find_by_key(mount.root(), "outer").unwrap();
    let mut parts = MountedParts::new(&tree, &mount, root, &CONTROL_TAGS[25]);
    let panel = WireAttachment::from_present(26, 3).unwrap();
    let pane = tree.find_by_key(mount.root(), "p").unwrap();
    assert_eq!(parts.wire_attachment(&mount, pane), Some(panel));
    assert!(parts.wire_nodes(&mount, panel).next().is_some());
    let projector = fret_base::ControlProjector::new(&mut tree);
    parts.clear(&mut tree, &projector);
    assert_eq!(parts.wire_attachment(&mount, pane), None);
    assert_eq!(parts.wire_nodes(&mount, panel).count(), 0);
}

#[test]
fn nested_same_kind_wires_ignore_visual_parts_and_keep_distinct_owners() {
    let bundle = wired();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_tags(CONTROL_TAGS),
        )
        .unwrap();
    let outer = tree.find_by_key(mount.root(), "outer").unwrap();
    let inner = tree.find_by_key(mount.root(), "inner").unwrap();
    let visual = tree.find_by_key(mount.root(), "visual").unwrap();
    let page = tree.find_by_key(mount.root(), "q").unwrap();
    assert_eq!(mount.wire_owner(page), Some(inner));
    assert_ne!(mount.wire_owner(page), Some(outer));
    assert_eq!(mount.part(visual), Some("panel"));
    assert_eq!(mount.controller_part(visual), None);
}

fn editors(trigger: Option<&str>) -> FretBundle {
    let wire = |name| {
        if trigger == Some(name) {
            "@wire(headless::Button::Trigger)"
        } else {
            ""
        }
    };
    FretBundle::compile_single_module(&format!(
        r#"@fret(1)
export component Main() {{
    state a: String = "First"
    state b: String = "Second"
    state c: String = "Other"
    base_button &owner {{
        text_input &first(value <=> a using .enter) {}
        text_input &second(value <=> b using .enter) {}
        text_input &other(value <=> c using .enter)
    }}
}}"#,
        wire("first"),
        wire("second")
    ))
    .unwrap()
}

#[test]
fn wire_reload_retires_only_editors_whose_role_changes() {
    let first = Some("first");
    let second = Some("second");
    for (before, after, active) in [
        (None, first, "first"),
        (first, None, "first"),
        (first, second, "first"),
        (first, second, "second"),
        (second, first, "other"),
        (first, first, "first"),
    ] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let options = BundleMountOptions::default().with_tags(CONTROL_TAGS);
        let mut mount = editors(before)
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        mount.take_delta(&mut store);
        let nodes = ["first", "second", "other"].map(|name| {
            let node = mount.named_node(name).unwrap();
            assert_eq!(mount.wire_attachment(node).is_some(), before == Some(name));
            (name, node, tree.occupant_id(node).unwrap())
        });
        let target = mount.named_node(active).unwrap();
        assert!(tree.set_focus_in(mount.root(), target));
        for event in [
            InputEvent::TextCommit("Draft".into()),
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
        let draft = tree.text_edit(target).unwrap().draft().to_owned();
        assert!(draft.contains("Draft"));
        let mark = tree.marked_range_utf16(target).unwrap();
        let capture = PointerCapture {
            id: PointerId::Touch(7),
            button: PointerButton::Primary,
            target,
            pointer_lock: false,
            cancel_on_escape: true,
        };
        assert!(tree.capture_pointer(CaptureRequest::pointer(capture)));
        mount
            .reload(&editors(after), "Main", &mut tree, &mut store, options)
            .unwrap();
        let delta = mount.take_delta(&mut store);
        let changed = |name| (before == Some(name)) != (after == Some(name));
        for (name, node, occupant) in nodes {
            assert_eq!(mount.named_node(name), Some(node));
            assert_eq!(mount.wire_attachment(node).is_some(), after == Some(name));
            assert_eq!(
                tree.occupant_id(node).unwrap() != occupant,
                changed(name),
                "{name}"
            );
            assert_eq!(
                delta.sessions_reset.contains(&node),
                changed(name),
                "{name}"
            );
        }
        if !changed(active) {
            assert_eq!(tree.focused(), Some(target));
            assert_eq!(tree.text_edit(target).unwrap().draft(), draft);
            assert_eq!(tree.marked_range_utf16(target), Some(mark));
            assert_eq!(tree.pointer_capture(capture.id), Some(capture));
        } else {
            assert_ne!(tree.focused(), Some(target));
            assert_eq!(
                tree.text_edit(target).unwrap().draft(),
                if active == "first" { "First" } else { "Second" }
            );
            assert_eq!(tree.marked_range_utf16(target), None);
            assert_eq!(tree.pointer_capture(capture.id), None);
        }
    }
}
