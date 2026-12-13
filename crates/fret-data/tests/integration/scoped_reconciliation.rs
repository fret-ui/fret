use std::{collections::BTreeSet, sync::Arc};

use fret_core::{
    Direction, PseudoState, SeatId, UiTree,
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::{
    DataStore, UiValue,
    patch::{DecoratorAttachment, MountDelta, TagSpec},
    runtime::{BundleError, BundleMountOptions, FretBundle, MountedBundle},
    schema::{ControlAttachErrorKind, PartRole, PartSpec},
};

fn compile(source: &str) -> FretBundle {
    FretBundle::compile_single_module(source).unwrap_or_else(|error| panic!("{error:#?}"))
}

fn mount(
    source: &str,
    tree: &mut UiTree,
    store: &mut DataStore,
    options: BundleMountOptions<'_>,
) -> MountedBundle {
    compile(source).mount("Main", tree, store, options).unwrap()
}

#[test]
fn scoped_part_count_rejections_preserve_the_mounted_controller() {
    let source = r#"@fret(1)
extern readonly required: Bool
extern readonly duplicate: Bool
export component Main() {
    audit_control &control {
        if required { row &trigger as part trigger }
        if duplicate { row &extra as part trigger }
    }
}
"#;
    const PARTS: &[PartSpec] = &[PartSpec::required("trigger").with_max_count(1)];
    let tags = [TagSpec::new("audit_control", &[]).with_parts(PARTS)];
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [required, duplicate] = ["required", "duplicate"].map(|name| store.path(name));
    assert!(store.set(required, true.into()));
    assert!(store.set(duplicate, false.into()));
    let mut mounted = mount(
        source,
        &mut tree,
        &mut store,
        BundleMountOptions {
            extern_paths: &[required, duplicate],
            tags: &tags,
            capture_properties: true,
            ..Default::default()
        },
    );
    let control = mounted.named_node("control").unwrap();
    let part = mounted.named_node("trigger").unwrap();
    let occupant = tree.occupant_id(part).unwrap();
    let generation = mounted.structure_generation();
    let nodes: BTreeSet<_> = mounted.live_nodes().collect();
    let len = tree.len();
    let _ = mounted.take_delta();

    for (path, invalid, kind) in [
        (
            required,
            false,
            ControlAttachErrorKind::Missing {
                minimum: 1,
                actual: 0,
            },
        ),
        (
            duplicate,
            true,
            ControlAttachErrorKind::Duplicate {
                maximum: 1,
                actual: 2,
            },
        ),
    ] {
        assert!(store.set(path, invalid.into()));
        let BundleError::ControlPart(error) = mounted.flush(&mut tree, &mut store).unwrap_err()
        else {
            panic!("expected a controller part rejection");
        };
        assert_eq!(error.tag, "audit_control");
        assert_eq!(error.part, "trigger");
        assert_eq!(error.kind, kind);
        assert_eq!(mounted.named_node("control"), Some(control));
        assert_eq!(mounted.named_node("trigger"), Some(part));
        assert_eq!(mounted.named_node("extra"), None);
        assert_eq!(mounted.live_nodes().collect::<BTreeSet<_>>(), nodes);
        assert_eq!(tree.children(control), [part]);
        assert_eq!(tree.occupant_id(part), Some(occupant));
        assert_eq!(tree.len(), len);
        assert_eq!(mounted.structure_generation(), generation);
        assert_eq!(mounted.take_delta(), MountDelta::default());
        assert!(store.set(path, (!invalid).into()));
        mounted.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mounted.structure_generation(), generation);
    }
}

#[test]
fn scoped_insertion_inherits_the_seat_and_respects_explicit_overrides() {
    let source = r#"@fret(1)
extern readonly shown: Bool
export component Main() {
    col @input_seat(.player) {
        text("Unchanged")
        if shown {
            button &child
            button &explicit @input_seat(.menu)
        }
    }
}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.path("shown");
    assert!(store.set(shown, false.into()));
    let mut mounted = mount(
        source,
        &mut tree,
        &mut store,
        BundleMountOptions {
            extern_paths: &[shown],
            input_roles: &[("player".into(), SeatId(2)), ("menu".into(), SeatId(3))],
            ..Default::default()
        },
    );
    assert_eq!(mounted.named_node("child"), None);
    assert!(store.set(shown, true.into()));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mounted.last_flush_node_count(), 2);
    for (handle, role, seat) in [
        ("child", "player", SeatId(2)),
        ("explicit", "menu", SeatId(3)),
    ] {
        let node = mounted.named_node(handle).unwrap();
        assert_eq!(mounted.input_role(node), Some(role));
        assert_eq!(mounted.input_scope_seat(&tree, node), Some(seat));
    }
}

#[test]
fn caller_handle_tracks_the_first_root_of_if_and_match_components() {
    for body in [
        r#"if shown { text("On") } else { text("Off") }"#,
        r#"match shown { true => { text("On") } false => { text("Off") } }"#,
    ] {
        let source = format!(
            r#"@fret(1)
extern readonly shown: Bool
component Child() {{ {body} }}
export component Main() {{ col &parent {{ Child &child; text("Sibling") }} }}
"#
        );
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let shown = store.path("shown");
        assert!(store.set(shown, false.into()));
        let mut mounted = mount(
            &source,
            &mut tree,
            &mut store,
            BundleMountOptions {
                extern_paths: &[shown],
                ..Default::default()
            },
        );
        let parent = mounted.named_node("parent").unwrap();
        let sibling = tree.children(parent)[1];
        assert_eq!(mounted.named_node("child"), Some(tree.children(parent)[0]));
        for (value, caption) in [(true, "On"), (false, "Off")] {
            assert!(store.set(shown, value.into()));
            mounted.flush(&mut tree, &mut store).unwrap();
            let root = mounted.named_node("child").unwrap();
            assert_eq!(tree.children(parent), [root, sibling]);
            assert_eq!(tree.text_content(root).unwrap().as_str(), caption);
        }
    }
}

#[test]
fn caller_handle_follows_an_initially_empty_component_root_loop() {
    let source = r#"@fret(1)
extern readonly rows: List<String>
component Child() { for item in rows key item { text(item, key: item) } }
export component Main() { col &parent { Child &child; text("Sibling") } }
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let rows = store.path("rows");
    assert!(store.set(rows, strings(&[])));
    let mut mounted = mount(
        source,
        &mut tree,
        &mut store,
        BundleMountOptions {
            extern_paths: &[rows],
            ..Default::default()
        },
    );
    let parent = mounted.named_node("parent").unwrap();
    let sibling = tree.children(parent)[0];
    assert_eq!(mounted.named_node("child"), None);
    assert!(store.set(rows, strings(&["one", "two"])));
    mounted.flush(&mut tree, &mut store).unwrap();
    let [one, two, stable]: [_; 3] = tree.children(parent).try_into().unwrap();
    assert_eq!(mounted.named_node("child"), Some(one));
    assert_eq!(stable, sibling);
    assert!(store.set(rows, strings(&["two", "one"])));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(parent), [two, one, sibling]);
    assert_eq!(mounted.named_node("child"), Some(two));
    assert!(store.set(rows, strings(&[])));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(parent), [sibling]);
    assert_eq!(mounted.named_node("child"), None);
}

#[test]
fn later_component_root_can_change_locally_while_the_caller_handle_stays_bound() {
    let source = r#"@fret(1)
extern readonly shown: Bool
component Child() { text("First"); if shown { text("Second") } }
export component Main() { col &parent { Child &child } }
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.path("shown");
    assert!(store.set(shown, false.into()));
    let mut mounted = mount(
        source,
        &mut tree,
        &mut store,
        BundleMountOptions {
            extern_paths: &[shown],
            ..Default::default()
        },
    );
    let parent = mounted.named_node("parent").unwrap();
    let first = mounted.named_node("child").unwrap();
    assert_eq!(tree.children(parent), [first]);
    assert!(store.set(shown, true.into()));
    mounted.flush(&mut tree, &mut store).unwrap();
    let [stable, second]: [_; 2] = tree.children(parent).try_into().unwrap();
    assert_eq!(stable, first);
    assert_eq!(mounted.named_node("child"), Some(first));
    assert_eq!(tree.text_content(second).unwrap().as_str(), "Second");
    assert_eq!(mounted.last_flush_node_count(), 1);
}

fn strings(values: &[&str]) -> UiValue {
    values
        .iter()
        .copied()
        .map(UiValue::from)
        .collect::<Vec<_>>()
        .into()
}

#[test]
fn caller_part_override_reaches_inserted_and_reordered_keyed_exports() {
    let source = r#"@fret(1)
extern readonly rows: List<String>
component Items() {
    col {
        for item in rows key item { row(key: item) as export part item: Skin<Paint> }
    }
}
component Forwarded() { Items() { export part surface = item } }
export component Main() { Forwarded &list { override part surface { opacity: 0.25 } } }
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let rows = store.path("rows");
    assert!(store.set(rows, strings(&["first", "second"])));
    let mut mounted = mount(
        source,
        &mut tree,
        &mut store,
        BundleMountOptions {
            extern_paths: &[rows],
            ..Default::default()
        },
    );
    let list = mounted.named_node("list").unwrap();
    let [first, second]: [_; 2] = tree.children(list).try_into().unwrap();
    for node in [first, second] {
        assert_eq!(tree.style(node).unwrap().opacity, 0.25);
    }
    assert!(store.set(rows, strings(&["second", "third", "first"])));
    mounted.flush(&mut tree, &mut store).unwrap();
    let third = tree.find_by_key(list, "third").unwrap();
    assert_eq!(mounted.named_node("list"), Some(list));
    assert_eq!(tree.children(list), [second, third, first]);
    for node in [second, third, first] {
        assert_eq!(tree.style(node).unwrap().opacity, 0.25);
    }
}

#[test]
fn inserted_component_arguments_and_live_bindings_use_lexical_direction() {
    let source = r#"@fret(1)
extern readonly shown: Bool
extern readonly right_to_left: Bool
component Child(rtl: Bool) {
    let local: Bool = $view.is_rtl
    row {
        text(rtl ? "argument rtl" : "argument ltr")
        text(local ? "binding rtl" : "binding ltr")
    }
}
export component Main() {
    col &parent(direction: right_to_left ? .rtl : .ltr) {
        if shown { Child(rtl: $view.is_rtl) }
    }
}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [shown, direction] = ["shown", "right_to_left"].map(|name| store.path(name));
    assert!(store.set(shown, false.into()));
    assert!(store.set(direction, true.into()));
    let mut mounted = mount(
        source,
        &mut tree,
        &mut store,
        BundleMountOptions {
            extern_paths: &[shown, direction],
            ..Default::default()
        },
    );
    let parent = mounted.named_node("parent").unwrap();
    assert_eq!(tree.root_direction(), Direction::Ltr);
    assert_eq!(tree.resolved_layout_direction(parent), Direction::Rtl);
    assert!(tree.children(parent).is_empty());
    assert!(store.set(shown, true.into()));
    mounted.flush(&mut tree, &mut store).unwrap();
    let [child]: [_; 1] = tree.children(parent).try_into().unwrap();
    let [argument, binding]: [_; 2] = tree.children(child).try_into().unwrap();
    assert_eq!(
        tree.text_content(argument).unwrap().as_str(),
        "argument rtl"
    );
    assert_eq!(tree.text_content(binding).unwrap().as_str(), "binding rtl");
    for (rtl, name) in [(false, "ltr"), (true, "rtl")] {
        assert!(store.set(direction, rtl.into()));
        mounted.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.children(parent), [child]);
        assert_eq!(
            tree.text_content(argument).unwrap().as_str(),
            format!("argument {name}")
        );
        assert_eq!(
            tree.text_content(binding).unwrap().as_str(),
            format!("binding {name}")
        );
    }
}

#[test]
fn a_permanent_overlay_with_a_conditional_anchor_obeys_capacity_atomically() {
    let source = r#"@fret(1)
extern readonly busy: Bool
extern readonly shown: Bool
export component Main() {
    stack &host(w: 100px, h: 100px) @portal_host(space: .local, clip: .panel, modal: .local) {
        frame &busy_layer(w: 20px, h: 20px, open: busy) @portal(to: &host)
        frame &popup(w: 20px, h: 20px) @portal(to: &host) @anchor_to(&anchor)
        if shown { button &anchor(w: 10px, h: 10px) }
    }
}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [busy, shown] = ["busy", "shown"].map(|name| store.path(name));
    assert!(store.set(busy, true.into()));
    assert!(store.set(shown, false.into()));
    let mut mounted = mount(
        source,
        &mut tree,
        &mut store,
        BundleMountOptions {
            extern_paths: &[busy, shown],
            capture_properties: true,
            ..Default::default()
        },
    );
    let lifetime = Arc::new(());
    tree.set_mount_interaction_limits(mounted.root(), Arc::downgrade(&lifetime), 1, 0)
        .unwrap();
    let popup = mounted.named_node("popup").unwrap();
    let busy_layer = mounted.named_node("busy_layer").unwrap();
    let opening = tree.opening_id(busy_layer).unwrap();
    let layers = |tree: &UiTree| {
        tree.layers()
            .paint_order()
            .map(|layer| layer.root)
            .collect::<Vec<_>>()
    };
    let before_layers = layers(&tree);
    assert_eq!(before_layers, [busy_layer]);
    assert_eq!(mounted.named_node("anchor"), None);
    assert!(mounted.portal_spec(popup, &tree, &store).is_none());
    let nodes: BTreeSet<_> = mounted.live_nodes().collect();
    let generation = mounted.structure_generation();
    let len = tree.len();
    let _ = mounted.take_delta();
    let unchanged = |mount: &mut MountedBundle, tree: &UiTree, store: &DataStore| {
        assert_eq!(mount.named_node("anchor"), None);
        assert_eq!(mount.named_node("popup"), Some(popup));
        assert_eq!(mount.live_nodes().collect::<BTreeSet<_>>(), nodes);
        assert_eq!(mount.take_delta(), MountDelta::default());
        assert_eq!(mount.structure_generation(), generation);
        assert_eq!(tree.len(), len);
        assert_eq!(layers(tree), before_layers);
        assert_eq!(tree.opening_id(busy_layer), Some(opening));
        assert_eq!(tree.opening_id(popup), None);
        assert!(mount.portal_spec(popup, tree, store).is_none());
    };
    assert!(store.set(shown, true.into()));
    let error = mounted.flush(&mut tree, &mut store).unwrap_err();
    assert!(error.to_string().contains("Overlays limit of 1 exceeded"));
    unchanged(&mut mounted, &tree, &store);
    assert!(store.set(shown, false.into()));

    let ingress = store.enable_ingress();
    ingress.submit(shown, true.into());
    let revision = store.value_revision();

    let error = store
        .publish_frame_with_bundles(&mut tree, [], [&mut mounted])
        .unwrap_err();
    assert!(
        error.message.contains("Overlays limit of 1 exceeded"),
        "{error}"
    );
    unchanged(&mut mounted, &tree, &store);
    assert_eq!(store.value_revision(), revision);
    assert_eq!(store.get(shown), Some(&false.into()));
    assert!(!ingress.is_empty());

    ingress.submit(busy, false.into());
    store
        .publish_frame_with_bundles(&mut tree, [], [&mut mounted])
        .unwrap();
    let anchor = mounted.named_node("anchor").unwrap();
    assert_eq!(layers(&tree), [popup]);
    assert_eq!(
        mounted
            .portal_spec(popup, &tree, &store)
            .unwrap()
            .anchor
            .unwrap()
            .node,
        anchor
    );
    assert!(ingress.is_empty());
}

#[test]
fn deleting_a_child_keeps_its_portal_exit_snapshot_until_completion_or_reversal() {
    let source = r#"@fret(1)
extern readonly open: Bool
extern readonly shown: Bool
keyframes leave { from { opacity: 1 } to { opacity: 0 } }
export component Main() {
    stack &host(w: 200px, h: 100px) @portal_host(space: .local, clip: .panel, modal: .local) {
        col &popup(w: 80px, h: 45px, open: open) @portal(to: &host)
            @animation(frames: leave, track: "leave", duration: 1s, curve: .linear, phase: .exit) {
            text &stable("Survives")
            if shown { text &child("Frozen") }
        }
    }
}
"#;
    for (delete_on_close, reopen) in [(false, false), (false, true), (true, false), (true, true)] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let [open, shown] = ["open", "shown"].map(|name| store.path(name));
        assert!(store.set(open, true.into()));
        assert!(store.set(shown, true.into()));
        let mut mounted = mount(
            source,
            &mut tree,
            &mut store,
            BundleMountOptions {
                extern_paths: &[open, shown],
                ..Default::default()
            },
        );
        let [popup, stable, child] =
            ["popup", "stable", "child"].map(|name| mounted.named_node(name).unwrap());
        let opening = tree.opening_id(popup).unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 100.0])));
        let bounds = tree.bounds(child).unwrap();
        assert!(store.set(open, false.into()));
        if delete_on_close {
            assert!(store.set(shown, false.into()));
        }
        mounted.flush(&mut tree, &mut store).unwrap();
        assert!(tree.is_exiting_snapshot(popup));
        assert!(tree.pseudo_state(popup).contains(PseudoState::EXITING));
        assert!(tree.tick_animations(0.25));

        if !delete_on_close {
            assert_eq!(mounted.named_node("child"), Some(child));
            assert!(store.set(shown, false.into()));
            mounted.flush(&mut tree, &mut store).unwrap();
        }
        assert_eq!(mounted.named_node("child"), None);
        assert!(!mounted.is_live_node(child));
        assert!(tree.is_exiting_snapshot(child));
        assert_eq!(tree.parent(child), Some(popup));
        assert_eq!(tree.bounds(child), Some(bounds));
        assert_eq!(tree.text_content(child).unwrap().as_str(), "Frozen");

        if reopen {
            assert!(store.set(open, true.into()));
        } else {
            let _ = tree.tick_animations(1.0);
        }
        mounted.flush(&mut tree, &mut store).unwrap();
        assert!(!tree.is_exiting_snapshot(popup));
        assert_eq!(mounted.named_node("popup"), Some(popup));
        assert_eq!(mounted.named_node("stable"), Some(stable));
        assert_eq!(
            tree.children(popup),
            [stable],
            "delete_on_close={delete_on_close}, reopen={reopen}"
        );
        assert!(tree.kind(child).is_none());
        assert_eq!(mounted.named_node("child"), None);
        assert_ne!(tree.opening_id(popup), Some(opening));
        assert_eq!(tree.opening_id(popup).is_some(), reopen);
    }
}

#[test]
fn surviving_accessibility_properties_follow_scoped_handle_lifetime() {
    let source = r#"@fret(1)
extern readonly shown: Bool
export component Main() {
    col {
        button &target(aria_labelledby: &label, aria_describedby: &label, aria_errormessage: &label)
        if shown { text &label("Required field") }
        text("Unchanged")
    }
}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.path("shown");
    assert!(store.set(shown, false.into()));
    let mut mounted = mount(
        source,
        &mut tree,
        &mut store,
        BundleMountOptions {
            extern_paths: &[shown],
            ..Default::default()
        },
    );
    let target = mounted.named_node("target").unwrap();
    let refs = |tree: &UiTree| {
        let semantics = tree.authored_semantics(target).unwrap();
        [
            semantics.labelled_by,
            semantics.described_by,
            tree.semantic_error_message_target(target),
        ]
    };
    assert_eq!(refs(&tree), [None; 3]);
    assert!(store.set(shown, true.into()));
    mounted.flush(&mut tree, &mut store).unwrap();
    let label = mounted.named_node("label").unwrap();
    assert_eq!(refs(&tree), [Some(label); 3]);
    assert_eq!(mounted.last_flush_node_count(), 2);
    assert!(store.set(shown, false.into()));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mounted.named_node("label"), None);
    assert_eq!(mounted.named_node("target"), Some(target));
    assert_eq!(refs(&tree), [None; 3]);
    assert_eq!(mounted.last_flush_node_count(), 1);
}

#[test]
fn permanent_decorator_attaches_when_its_conditional_target_mounts() {
    let source = r#"@fret(1)
extern readonly shown: Bool
export component Main() {
    col {
        audit_decorator &hint @attach_to(&target, route: .context)
        if shown { button &target }
    }
}
"#;
    let tags =
        [TagSpec::new("audit_decorator", &[]).with_root_part(PartRole::Decorator, &["context"])];
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.path("shown");
    assert!(store.set(shown, false.into()));
    let mut mounted = mount(
        source,
        &mut tree,
        &mut store,
        BundleMountOptions {
            extern_paths: &[shown],
            tags: &tags,
            ..Default::default()
        },
    );
    let decorator = mounted.named_node("hint").unwrap();
    assert!(mounted.decorator_attachments().is_empty());
    assert!(store.set(shown, true.into()));
    mounted.flush(&mut tree, &mut store).unwrap();
    let primary = mounted.named_node("target").unwrap();
    assert_eq!(
        mounted.decorator_attachments(),
        &[DecoratorAttachment {
            decorator,
            primary,
            route: Some("context".into()),
        }]
    );
    assert!(store.set(shown, false.into()));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mounted.named_node("hint"), Some(decorator));
    assert!(mounted.decorator_attachments().is_empty());
}
