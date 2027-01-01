use super::*;
use crate::{
    asset::{AssetUri, binding_path},
    patch::MountDelta,
};
use fret_core::{ResourceStatus, TextureResolution};
use fret_render::TextureId;

fn with_badge(source: &str) -> FretBundle {
    let mut fs = fret_compiler::MemoryPackageFs::new();
    fs.insert_text("fret.toml", "[package]\nname = 'retirement'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[assets]\ninclude = ['badge.png']\n");
    fs.insert_bytes(
        "badge.png",
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x10\0\0\0\x10".to_vec(),
    );
    fs.insert_text("main.fret", source);
    FretBundle::compile_package(&fs, "", None, &Default::default()).unwrap()
}

#[test]
fn root_loss_releases_bundle_subscriptions_and_handles_before_the_handle_is_dropped() {
    let bundle = with_badge(
        r#"@fret(1)
extern readonly faded: Bool
export component Main() {
    out observed: Bool = faded
    image &badge(asset("badge.png"), opacity: faded ? 0.5 : 1.0)
}
"#,
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let faded = store.path("faded");
    let uri = AssetUri::new("badge.png").unwrap();
    assert!(store.set(faded, false.into()));
    let _ = store.set_texture_resolution(&uri, TextureResolution::Loading);
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions {
                extern_paths: &[faded],
                ..Default::default()
            },
        )
        .unwrap();
    let badge = mount.named_node("badge").unwrap();
    let port = mount.entry_ports()[0].port_id();
    let binding = *mount.bundle.bus.externs.keys().next().unwrap();
    let texture = store.find_path(&binding_path(&uri)).unwrap();
    assert_eq!(mount.extern_path(binding), Some(faded));
    assert_eq!(mount.output(port), Some(&false.into()));
    assert_eq!(
        mount.resource_status(&store, badge),
        Some(ResourceStatus::Loading)
    );
    for path in [faded, texture] {
        assert!(store.bundle_changes.has_readers(path));
    }
    assert_eq!(mount.take_delta(&mut store).spawned, [badge]);

    assert!(tree.remove_subtree(mount.root()));
    assert!(mount.retire_if_root_lost(&mut tree, &mut store).unwrap());
    assert!(store.set(faded, true.into()));
    assert!(store.set_texture_resolution(&uri, TextureResolution::Ready(TextureId(7))));
    for path in [faded, texture] {
        assert!(!store.bundle_changes.has_readers(path));
    }
    assert_eq!(mount.named_node("badge"), None);
    assert_eq!(mount.extern_path(binding), None);
    assert_eq!(mount.output(port), None);
    assert!(mount.entry_ports().is_empty());
    assert_eq!(mount.asset_uri(&store, badge, "texture"), None);
    assert_eq!(mount.resource_status(&store, badge), None);
    assert_eq!(mount.take_delta(&mut store).removed, [badge]);
    assert!(!mount.retire_if_root_lost(&mut tree, &mut store).unwrap());
    assert_eq!(mount.take_delta(&mut store), MountDelta::default());
}

#[test]
fn branch_retirement_releases_routes_resources_and_focus_but_preserves_the_host() {
    let bundle = with_badge(
        r##"@fret(1)
extern readonly shown: Bool
extern readonly request: Int
state clicked: Bool = false
tokens Palette { ink: Color = #000000 }
theme warm for Palette { ink = #ff0000 }
export component Main() {
    stack &host(w: 100px, h: 100px) @scroll_scope() @portal_host(space: .local, clip: .panel, modal: .local) {
        if shown {
            scroll_view &viewport(axis: .y, w: 100px, h: 100px) { frame(w: 100px, h: 300px) }
            col &panel @theme(apply: warm) {
                image &badge(asset("badge.png"), opacity: scroll.progress_y)
                icon &mark(path: "icon://brand/logo", color: $Palette.ink)
                button &target(focusable: true) @focus(request: request) { on click => { set clicked = true } }
            }
        }
        frame &popup(w: 8px, h: 8px, open: true) @portal(to: &host)
    }
}
"##,
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [shown, request] = ["shown", "request"].map(|key| store.path(key));
    assert!(store.set(shown, true.into()));
    assert!(store.set(request, 0.into()));
    let uri = AssetUri::new("badge.png").unwrap();
    let _ = store.set_texture_resolution(&uri, TextureResolution::Loading);
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[shown, request]),
        )
        .unwrap();
    let texture = store.find_path(&binding_path(&uri)).unwrap();
    let popup = mount.named_node("popup").unwrap();
    let opening = tree.opening_id(popup).unwrap();
    for n in 1..=3 {
        let [badge, mark, target, panel, viewport] =
            ["badge", "mark", "target", "panel", "viewport"]
                .map(|name| mount.named_node(name).unwrap());
        assert!(
            mount
                .bundle
                .lifecycle
                .tables
                .published_icons
                .contains_key(&mark)
        );
        assert!(
            mount
                .bundle
                .lifecycle
                .tables
                .published_textures
                .contains_key(&badge)
        );
        assert!(
            mount
                .bundle
                .lifecycle
                .scroll_queries
                .inputs(mount.node_index(badge).unwrap(), &tree)
                .is_some()
        );
        assert!(
            mount.bundle.nodes[mount.node_index(panel).unwrap()]
                .theme_scope
                .is_some()
        );
        assert!(store.bundle_route_fingerprints(tree.id(), target).is_some());
        assert!(store.bundle_changes.has_readers(texture));
        assert!(store.set(request, UiValue::I64(n)));
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(store.set(shown, false.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        for node in [badge, mark, target, panel, viewport] {
            assert!(tree.kind(node).is_none());
            assert!(
                mount
                    .bundle
                    .lifecycle
                    .tables
                    .entries_for(node)
                    .next()
                    .is_none()
            );
            assert!(mount.node_index(node).is_none());
        }
        assert_eq!(tree.opening_id(popup), Some(opening));
        assert!(!store.bundle_changes.has_readers(texture));
        assert!(store.bundle_route_fingerprints(tree.id(), target).is_none());
        assert!(!store.settle_focus_requests(&mut tree, None));
        assert!(store.set(shown, true.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_ne!(mount.named_node("badge"), Some(badge));
    }
}

#[test]
fn exit_keeps_only_the_opening_until_reopened_or_finished() {
    let bundle=FretBundle::compile_single_module(r#"@fret(1)
extern readonly rows: List<Int>
keyframes leave { from { opacity: 1.0 } to { opacity: 0.0 } }
export component Main() {
    col &list {
        for item in rows key item {
            frame(w: 40px, h: 20px, bg: #123456)
                @animation(frames: leave, track: "leave", duration: 200ms, curve: .linear, phase: .exit)
        }
    }
}"#).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let rows = store.path("rows");
    let one = UiValue::from(vec![UiValue::I64(7)]);
    assert!(store.set(rows, one.clone()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[rows]),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let row = tree.children(list)[0];
    for reopen in [true, false] {
        tree.layout(fret_core::layout::LayoutPass::new(
            fret_core::layout::ViewportMetrics::new([120., 60.]),
        ));
        mount
            .bundle
            .lifecycle
            .tables
            .portal_bindings
            .entry(row)
            .or_default();
        mount
            .bundle
            .lifecycle
            .tables
            .transition_values
            .entry(row)
            .or_default();
        assert!(store.set(rows, UiValue::from(Vec::<UiValue>::new())));
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(tree.is_exiting_snapshot(row));
        assert!(mount.node_index(row).is_none());
        assert_eq!(
            mount
                .bundle
                .lifecycle
                .tables
                .entries_for(row)
                .collect::<Vec<_>>(),
            ["portal_bindings"]
        );
        if reopen {
            assert!(tree.tick_animations(0.05));
            assert!(store.set(rows, one.clone()));
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(tree.children(list), [row]);
            assert!(mount.node_index(row).is_some());
            assert!(!tree.is_exiting_snapshot(row));
        } else {
            assert!(tree.tick_animations(0.21));
            mount.flush(&mut tree, &mut store).unwrap();
            assert!(tree.kind(row).is_none());
            assert!(
                mount
                    .bundle
                    .lifecycle
                    .tables
                    .entries_for(row)
                    .next()
                    .is_none()
            );
        }
    }
}

#[test]
fn pending_properties_reject_foreign_trees_and_stores_with_overlapping_paths() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly flag: Bool
export component Main() { button &target(focusable: flag) as export part target: Skin<Paint> }
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let flag = store.path("flag");
    assert!(store.set(flag, false.into()));
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions {
                extern_paths: &[flag],
                capture_properties: true,
                ..Default::default()
            },
        )
        .unwrap();
    let node = mount.named_node("target").unwrap();
    assert!(store.set(flag, true.into()));
    let mut foreign = DataStore::new();
    let foreign_tree = UiTree::new();
    assert_eq!(
        mount.projected_property(&foreign_tree, &store, node, "focusable"),
        None
    );
    let check = |foreign: &DataStore| {
        assert_eq!(
            mount.projected_property(&tree, foreign, node, "focusable"),
            None
        );
        mount.visit_pending_control_bindings(
            foreign,
            |_, _| panic!("foreign binding"),
            |_| panic!("foreign node"),
        );
    };
    check(&foreign);
    let [x, y] = ["x", "y"].map(|name| foreign.path(name));
    let other = foreign.bundle_changes.subscribe(vec![x, y]).unwrap();
    assert!(foreign.set(y, true.into()));
    check(&foreign);
    assert!(other.any_pending(&foreign, |path| path == y));
    // Staged paths bypass the subscription inbox and can alias a local path ID.
    assert_eq!(x, flag);
    let mut publication = foreign.begin_publication().unwrap();
    publication
        .prepare_mount(MountToken::default(), |store| {
            assert!(store.set(x, true.into()));
            Ok(())
        })
        .unwrap();
    assert!(publication.staged_path_changed(flag));
    check(&publication);
    publication.reject_publication(&mut UiTree::new());
    let mut pending = Vec::new();
    mount.visit_pending_control_bindings(&store, |_, _| true, |id| pending.push(id));
    assert_eq!(pending, [node]);
    assert_eq!(
        mount.projected_property(&tree, &store, node, "focusable"),
        Some(true.into())
    );
}

#[test]
fn warmed_node_transitions_reuse_their_buffers() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
state clicked: Bool = false
state request: Int = 0
export component Main() {
    col &parent {
        button &a(focusable: true) @focus(request: request) { on click => { set clicked = true } }
        frame &b
    }
}
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let [parent, a, b] = ["parent", "a", "b"].map(|name| mount.named_node(name).unwrap());
    let index = mount.node_index(a).unwrap();
    assert!(store.bundle_route_fingerprints(tree.id(), a).is_some());
    assert!(
        mount
            .bundle
            .lifecycle
            .structure
            .focus_sites
            .contains(&(index as u32))
    );
    let _ = mount.take_delta(&mut store);
    // Measure only the retained dispatch. Tree admission and the owned delta
    // returned to the host have separate allocation budgets.
    for round in 0..12 {
        let occupant = tree.occupant_id(a).unwrap();
        mount
            .bundle
            .lifecycle
            .tables
            .pseudo_previews
            .insert(a, (occupant, fret_core::PseudoState::HOVERED));
        let request =
            crate::patch::FocusRequest::capture(&tree, a, fret_core::SeatId::PRIMARY).unwrap();
        store.queue_focus_request(&tree, a, request);
        tree.retire_occupant(a).unwrap();
        let measured = allocation_counter::measure(|| {
            mount.bundle.lifecycle.reorder(parent, &[a, b], &[b, a]);
            mount.bundle.lifecycle.reorder(parent, &[b, a], &[a, b]);
            mount.recycle_node(&mut tree, &mut store, index);
            mount.retire_nodes(
                &mut tree,
                &mut store,
                [(a, RetireMode::Remove)],
                &Default::default(),
            );
            mount.attach_node(&mut tree, &mut store, index, AttachMode::Fresh);
        });
        assert!(!occupant.is_live_in(&tree));
        assert!(
            mount
                .bundle
                .lifecycle
                .tables
                .entries_for(a)
                .next()
                .is_none()
        );
        assert_eq!(mount.take_delta(&mut store).removed, [a]);
        if round >= 2 {
            assert_eq!(measured.bytes_total, 0, "{measured:?}");
        }
        assert_eq!(mount.node_index(a), Some(index));
        mount.record_control_node(a, index, true);
        assert_eq!(mount.take_delta(&mut store).spawned, [a]);
    }
}

#[test]
fn recycled_virtual_images_receive_updates_only_for_the_current_occupant() {
    use crate::{ValueKey, patch::VirtualRowSize};
    let bundle = with_badge(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 40px) {
        for item in @virtual(rows, extent: 20px, capacity: 2, overscan: 0) {
            row(h: 20px) { image(asset("badge.png")); text(f"{item}") }
        }
    }
}
"#,
    );
    let snapshot = |revision: u64, key: i64| {
        VirtualAdapterSnapshot::new(
            1,
            revision,
            vec![
                (ValueKey::I64(1), 1.into()),
                (ValueKey::I64(key), key.into()),
            ],
            0..2,
            VirtualRowSize::Fixed(20.),
        )
        .unwrap()
    };
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(1, 2)).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let uri = AssetUri::new("badge.png").unwrap();
    let _ = store.set_texture_resolution(&uri, TextureResolution::Loading);
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let images = [0, 1].map(|i| tree.children(tree.children(list)[i])[0]);
    let [kept, departed] = images.map(|image| tree.occupant_id(image).unwrap());
    mount.bundle.lifecycle.tables.inspected_node = Some(departed);
    mount
        .bundle
        .lifecycle
        .tables
        .pseudo_previews
        .insert(departed.node(), (departed, fret_core::PseudoState::HOVERED));
    mount
        .set_virtual_adapter(&mut tree, &mut store, "rows", snapshot(2, 3))
        .unwrap();
    assert!(kept.is_live_in(&tree));
    assert!(!departed.is_live_in(&tree));
    assert_eq!(tree.children(tree.children(list)[1])[0], departed.node());
    assert!(
        !mount
            .bundle
            .lifecycle
            .tables
            .pseudo_previews
            .contains_key(&departed.node())
    );
    assert!(mount.bundle.lifecycle.tables.inspected_node.is_none());
    assert!(store.set_texture_resolution(&uri, TextureResolution::Ready(TextureId(11))));
    mount.flush(&mut tree, &mut store).unwrap();
    for image in images {
        assert_eq!(
            mount.resource_status(&store, image),
            Some(ResourceStatus::Ready)
        );
        assert_eq!(tree.resource_status(image), Some(ResourceStatus::Ready));
    }
}
