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

fn compile_source_app(source: &str) -> FretBundle {
    let mut fs = fret_compiler::MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname = 'dyn_img'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n",
    );
    fs.insert_text("main.fret", source);
    FretBundle::compile_package(&fs, "", None, &Default::default()).unwrap()
}

#[test]
fn dynamic_image_keys_bind_reactively_switch_cleanly_and_never_leak_subscriptions() {
    use fret_core::NodeKind;
    use fret_render::Color;

    let bundle = compile_source_app(
        r##"@fret(1)
extern readonly primary_key: String?
extern readonly fallback_key: String?
extern readonly shown: Bool

export component Main() {
    col(w: 160px, h: 160px) {
        sprite &hero(
            w: 32px,
            h: 32px,
            texture: primary_key,
            fallback_texture: fallback_key,
            fallback_color: #224466,
        )
        image &portrait(
            primary_key,
            w: 32px,
            h: 32px,
            fallback_texture: fallback_key,
            fallback_color: #112233,
        )
        nine_slice &frame(
            w: 48px,
            h: 48px,
            texture: primary_key,
            nine_slice: (4px, 4px, 4px, 4px),
            fallback_texture: fallback_key,
        )
        if shown {
            sprite &temp(w: 16px, h: 16px, texture: primary_key)
        }
    }
}
"##,
    );

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let primary = store.path("primary_key");
    let fallback = store.path("fallback_key");
    let shown = store.path("shown");

    let uri_a = AssetUri::new("icons/hero_a").unwrap();
    let uri_b = AssetUri::new("icons/hero_b").unwrap();
    let uri_fb = AssetUri::new("icons/placeholder").unwrap();

    // Pre-mount registration for hero_a and placeholder; hero_b is NOT registered yet!
    assert!(store.set_texture_resolution(&uri_a, TextureResolution::Ready(TextureId(101))));
    assert!(store.set_texture_resolution(&uri_fb, TextureResolution::Ready(TextureId(900))));
    assert!(store.set(primary, UiValue::from("icons/hero_a")));
    assert!(store.set(fallback, UiValue::from("icons/placeholder")));
    assert!(store.set(shown, true.into()));

    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[primary, fallback, shown]),
        )
        .unwrap();

    let hero = mount.named_node("hero").unwrap();
    let portrait = mount.named_node("portrait").unwrap();
    let frame = mount.named_node("frame").unwrap();
    let temp = mount.named_node("temp").unwrap();
    let path_a = store.find_path(&binding_path(&uri_a)).unwrap();
    let path_fb = store.find_path(&binding_path(&uri_fb)).unwrap();

    // Pre-mount resolution works immediately across sprite, positional image, and nine_slice.
    for (node, prop) in [
        (hero, "texture"),
        (portrait, "src"),
        (frame, "texture"),
        (temp, "texture"),
    ] {
        assert!(matches!(
            tree.kind(node),
            Some(NodeKind::Sprite {
                texture: TextureId(101),
                ..
            })
        ));
        assert_eq!(
            mount.resource_status(&store, node),
            Some(ResourceStatus::Ready)
        );
        assert_eq!(mount.asset_uri(&store, node, prop), Some("icons/hero_a"));
    }
    assert_eq!(
        tree.texture_resource(hero).and_then(|r| r.fallback_texture),
        Some(TextureId(900))
    );
    assert!(store.bundle_changes.has_readers(path_a));
    assert!(store.bundle_changes.has_readers(path_fb));

    // Switch to hero_b BEFORE set_texture_resolution("icons/hero_b") has ever been called!
    assert!(store.set(primary, UiValue::from("icons/hero_b")));
    mount.flush(&mut tree, &mut store).unwrap();

    // Old path_a must be unsubscribed immediately (zero stale subscription leak!).
    assert!(!store.bundle_changes.has_readers(path_a));
    let path_b = store
        .find_path(&binding_path(&uri_b))
        .expect("dynamic key must intern PathOrigin::Asset on flush");
    assert!(store.bundle_changes.has_readers(path_b));
    assert_eq!(
        mount.resource_status(&store, hero),
        Some(ResourceStatus::Loading)
    );
    // Fallback texture remains ready while hero_b is loading.
    assert_eq!(
        tree.texture_resource(hero)
            .and_then(|r| r.effective_texture(None)),
        Some(TextureId(900))
    );

    // Post-mount async resolution via DataStore::flush updates all subscribed nodes!
    assert!(store.set_texture_resolution(&uri_b, TextureResolution::Ready(TextureId(202))));
    store.flush(&mut tree);
    for node in [hero, portrait, frame, temp] {
        assert!(matches!(
            tree.kind(node),
            Some(NodeKind::Sprite {
                texture: TextureId(202),
                ..
            })
        ));
        assert_eq!(tree.resource_status(node), Some(ResourceStatus::Ready));
    }

    // Hot-swap hero_b to a new TextureId and flush through mount.flush!
    assert!(store.set_texture_resolution(&uri_b, TextureResolution::Ready(TextureId(203))));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(matches!(
        tree.kind(hero),
        Some(NodeKind::Sprite {
            texture: TextureId(203),
            ..
        })
    ));

    // Switch through null, empty string, and path-traversal URI: no panic, clean fallback, zero leaks.
    for invalid in [
        UiValue::Null,
        UiValue::from(""),
        UiValue::from("../secret.png"),
    ] {
        assert!(store.set(primary, invalid));
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(!store.bundle_changes.has_readers(path_b));
        assert!(matches!(
            tree.kind(hero),
            Some(NodeKind::Sprite {
                texture: TextureId(0),
                ..
            })
        ));
        assert_eq!(
            tree.texture_resource(hero)
                .and_then(|r| r.effective_texture(Some(TextureId(0)))),
            Some(TextureId(900))
        );
        // Image also keeps fallback render when src is null/empty/invalid.
        assert!(matches!(
            tree.kind(portrait),
            Some(NodeKind::Sprite {
                texture: TextureId(0),
                ..
            })
        ));
    }

    // Also clear fallback_key -> fallback_color takes over cleanly and path_fb unsubscribes.
    assert!(store.set(fallback, UiValue::Null));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(!store.bundle_changes.has_readers(path_fb));
    assert_eq!(
        tree.texture_resource(hero)
            .and_then(|r| r.fallback_color(Some(TextureId(0)))),
        Some(Color::from_srgb8(0x22, 0x44, 0x66, 0xff))
    );

    // Switch back to hero_a, then unmount conditional branch and verify readers track cleanly.
    assert!(store.set(primary, UiValue::from("icons/hero_a")));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(store.bundle_changes.has_readers(path_a));
    assert!(matches!(
        tree.kind(hero),
        Some(NodeKind::Sprite {
            texture: TextureId(101),
            ..
        })
    ));

    assert!(store.set(shown, false.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mount.named_node("temp"), None);
    assert!(store.bundle_changes.has_readers(path_a));

    // Retiring root releases all dynamic texture readers immediately.
    assert!(tree.remove_subtree(mount.root()));
    assert!(mount.retire_if_root_lost(&mut tree, &mut store).unwrap());
    assert!(!store.bundle_changes.has_readers(path_a));
    assert!(!store.bundle_changes.has_readers(path_b));
    assert!(!store.bundle_changes.has_readers(path_fb));
}

#[test]
fn dynamic_image_keys_in_for_loop_with_uv_and_nearest_sampling() {
    use fret_core::NodeKind;
    use fret_render::{TextureSampling, UvRect};

    let bundle = compile_source_app(
        r#"@fret(1)
struct Slot {
    id: String,
    icon: String,
    uv: (Number, Number, Number, Number),
}

extern readonly slots: List<Slot>

export component Main() {
    row &bar(w: 200px, h: 40px) {
        for item in slots key item.id {
            sprite(
                w: 32px,
                h: 32px,
                texture: item.icon,
                uv: item.uv,
                sampling: .nearest,
            )
        }
    }
}
"#,
    );

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let slots = store.path("slots");
    let sword = AssetUri::new("skills/sword").unwrap();
    let shield = AssetUri::new("skills/shield").unwrap();
    assert!(store.set_texture_resolution(&sword, TextureResolution::Ready(TextureId(31))));

    let slot_val = |id: &str, icon: &str, u0: f64, v0: f64, u1: f64, v1: f64| {
        UiValue::List(
            vec![
                UiValue::from(id),
                UiValue::from(icon),
                UiValue::List(
                    vec![
                        UiValue::F64(u0),
                        UiValue::F64(v0),
                        UiValue::F64(u1),
                        UiValue::F64(v1),
                    ]
                    .into(),
                ),
            ]
            .into(),
        )
    };
    assert!(
        store.set(
            slots,
            UiValue::List(
                vec![
                    slot_val("s1", "skills/sword", 0.0, 0.0, 0.5, 0.5),
                    slot_val("s2", "skills/shield", 0.5, 0.5, 1.0, 1.0),
                ]
                .into(),
            ),
        )
    );

    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[slots]),
        )
        .unwrap();

    let bar = mount.named_node("bar").unwrap();
    let children = tree.children(bar).to_vec();
    assert_eq!(children.len(), 2);
    assert_eq!(
        tree.kind(children[0]),
        Some(&NodeKind::Sprite {
            texture: TextureId(31),
            uv: UvRect {
                u0: 0.0,
                v0: 0.0,
                u1: 0.5,
                v1: 0.5,
            },
            nine_slice: None,
        })
    );
    assert_eq!(
        tree.style(children[0]).unwrap().texture_sampling,
        TextureSampling::Nearest
    );
    // Second slot's texture resolves asynchronously after mount.
    assert_eq!(
        tree.kind(children[1]),
        Some(&NodeKind::Sprite {
            texture: TextureId(0),
            uv: UvRect {
                u0: 0.5,
                v0: 0.5,
                u1: 1.0,
                v1: 1.0,
            },
            nine_slice: None,
        })
    );
    assert!(store.set_texture_resolution(&shield, TextureResolution::Ready(TextureId(32))));
    store.flush(&mut tree);
    assert_eq!(
        tree.kind(children[1]),
        Some(&NodeKind::Sprite {
            texture: TextureId(32),
            uv: UvRect {
                u0: 0.5,
                v0: 0.5,
                u1: 1.0,
                v1: 1.0,
            },
            nine_slice: None,
        })
    );

    // Removing the second row unsubscribes skills/shield with zero leaks.
    let shield_path = store.find_path(&binding_path(&shield)).unwrap();
    let sword_path = store.find_path(&binding_path(&sword)).unwrap();
    assert!(store.bundle_changes.has_readers(shield_path));
    assert!(store.set(
        slots,
        UiValue::List(vec![slot_val("s1", "skills/sword", 0.0, 0.0, 0.5, 0.5)].into()),
    ));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(store.bundle_changes.has_readers(sword_path));
    assert!(!store.bundle_changes.has_readers(shield_path));
}

#[test]
fn sandboxed_mount_ignores_dynamic_string_texture_keys() {
    use crate::SandboxPolicy;
    use fret_core::NodeKind;
    use fret_render::Color;

    let bundle = compile_source_app(
        r##"@fret(1)
extern readonly icon_key: String

export component Main() {
    sprite &icon(w: 32px, h: 32px, texture: icon_key, fallback_color: #cc4422)
}
"##,
    );

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let key = store.path("icon_key");
    let secret_tex = AssetUri::new("host/private_avatar").unwrap();
    assert!(store.set_texture_resolution(&secret_tex, TextureResolution::Ready(TextureId(777))));
    assert!(store.set(key, UiValue::from("host/private_avatar")));

    let ns = crate::MountId("mod.sandbox_demo".into());
    let mut policy = SandboxPolicy::for_mount(ns.clone());
    policy.allow_read("icon_key");
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions {
                extern_paths: &[key],
                sandbox: Some(&policy),
                namespace: Some(&ns),
                ..Default::default()
            },
        )
        .unwrap();

    let icon = mount.named_node("icon").unwrap();
    assert!(matches!(
        tree.kind(icon),
        Some(NodeKind::Sprite {
            texture: TextureId(0),
            ..
        })
    ));
    assert_eq!(
        tree.texture_resource(icon)
            .and_then(|r| r.fallback_color(Some(TextureId(0)))),
        Some(Color::from_srgb8(0xcc, 0x44, 0x22, 0xff))
    );
    let tex_path = store.find_path(&binding_path(&secret_tex)).unwrap();
    assert!(!store.bundle_changes.has_readers(tex_path));

    // Even after a store update, sandboxed mount must never resolve host dynamic texture keys.
    assert!(store.set_texture_resolution(&secret_tex, TextureResolution::Ready(TextureId(778))));
    store.flush(&mut tree);
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(matches!(
        tree.kind(icon),
        Some(NodeKind::Sprite {
            texture: TextureId(0),
            ..
        })
    ));
}

#[test]
fn exiting_dynamic_texture_node_unsubscribes_cleanly_on_exit_completion() {
    use fret_core::layout::{LayoutPass, ViewportMetrics};

    let bundle = compile_source_app(
        r#"@fret(1)
extern readonly shown: Bool
extern readonly icon_key: String
keyframes fade_out { from { opacity: 1.0 } to { opacity: 0.0 } }

export component Main() {
    col(w: 120px, h: 120px) {
        if shown {
            col &panel(w: 64px, h: 64px)
                @animation(track: "exit", frames: fade_out, duration: 200ms, curve: .linear, phase: .exit) {
                sprite &hero(w: 32px, h: 32px, texture: icon_key)
            }
        }
    }
}
"#,
    );

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.path("shown");
    let icon_key = store.path("icon_key");
    let uri = AssetUri::new("exit_hero/portrait_01").unwrap();
    assert!(store.set_texture_resolution(&uri, TextureResolution::Ready(TextureId(51))));
    assert!(store.set(shown, true.into()));
    assert!(store.set(icon_key, UiValue::from("exit_hero/portrait_01")));

    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[shown, icon_key]),
        )
        .unwrap();
    let panel = mount.named_node("panel").unwrap();
    let hero = mount.named_node("hero").unwrap();
    let tex_path = store.find_path(&binding_path(&uri)).unwrap();
    assert!(store.bundle_changes.has_readers(tex_path));

    tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 120.0])));
    assert!(store.set(shown, false.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.is_exiting_snapshot(panel));

    // Advance exit animation to completion and flush retirement.
    assert!(tree.tick_animations(0.25));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(!tree.is_exiting_snapshot(panel));
    assert!(tree.kind(hero).is_none());
    assert!(!store.bundle_changes.has_readers(tex_path));
    if let Some(inputs) = &mount.bundle.lifecycle.resources.texture_inputs {
        assert!(!inputs.reads(tex_path));
    }
}

#[test]
fn repeated_readonly_updates_before_reconcile_deferred_preserve_dynamic_subscription() {
    use fret_core::NodeKind;

    let bundle = compile_source_app(
        r#"@fret(1)
extern readonly icon_key: String?

export component Main() {
    sprite &hero(w: 32px, h: 32px, texture: icon_key)
}
"#,
    );

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let icon_key = store.path("icon_key");
    let uri = AssetUri::new("deferred/sword_icon").unwrap();
    // Pre-intern path as Loading BEFORE mount so store.find_path returns Some(path),
    // while the mount initially starts with icon_key = null (so path is NOT subscribed).
    let _ = store.set_texture_resolution(&uri, TextureResolution::Loading);
    let _ = store.set(icon_key, UiValue::Null);

    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[icon_key]),
        )
        .unwrap();
    let hero = mount.named_node("hero").unwrap();
    let index = mount.node_index(hero).unwrap();
    let tex_path = store.find_path(&binding_path(&uri)).unwrap();
    assert!(!store.bundle_changes.has_readers(tex_path));

    // Switch key and perform TWO back-to-back read-only re-projections before any reconcile_deferred!
    assert!(store.set(icon_key, UiValue::from("deferred/sword_icon")));
    mount
        .refresh_transition_node(&mut tree, &store, index)
        .unwrap();
    mount
        .refresh_transition_node(&mut tree, &store, index)
        .unwrap();

    // Now resolve the texture asynchronously and flush via DataStore::flush.
    assert!(store.set_texture_resolution(&uri, TextureResolution::Ready(TextureId(88))));
    assert!(store.bundle_changes.has_readers(tex_path));
    store.flush(&mut tree);
    assert!(matches!(
        tree.kind(hero),
        Some(NodeKind::Sprite {
            texture: TextureId(88),
            ..
        })
    ));
}

#[test]
fn dynamic_branch_mounting_null_texture_primitive_initializes_texture_inputs() {
    use fret_core::NodeKind;

    let bundle = compile_source_app(
        r#"@fret(1)
extern readonly shown: Bool
extern readonly icon_key: String?

export component Main() {
    col(w: 80px, h: 80px) {
        if shown {
            sprite &hero(w: 32px, h: 32px, texture: icon_key)
        }
    }
}
"#,
    );

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.path("shown");
    let icon_key = store.path("icon_key");
    let uri = AssetUri::new("late_branch/shield_icon").unwrap();
    assert!(store.set(shown, false.into()));
    let _ = store.set(icon_key, UiValue::Null);

    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[shown, icon_key]),
        )
        .unwrap();
    assert!(mount.bundle.lifecycle.resources.texture_inputs.is_none());

    // Attach the branch with texture = null: TextureInputs must be initialized immediately.
    assert!(store.set(shown, true.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(mount.bundle.lifecycle.resources.texture_inputs.is_some());

    // Even a read-only refresh now records deferred sync properly before set_texture_resolution.
    let hero = mount.named_node("hero").unwrap();
    let index = mount.node_index(hero).unwrap();
    assert!(store.set(icon_key, UiValue::from("late_branch/shield_icon")));
    mount
        .refresh_transition_node(&mut tree, &store, index)
        .unwrap();
    assert!(store.set_texture_resolution(&uri, TextureResolution::Ready(TextureId(99))));
    store.flush(&mut tree);
    assert!(matches!(
        tree.kind(hero),
        Some(NodeKind::Sprite {
            texture: TextureId(99),
            ..
        })
    ));
}

#[test]
fn steady_state_reprojection_of_unchanged_dynamic_texture_key_allocates_zero_heap() {
    let bundle = compile_source_app(
        r#"@fret(1)
extern readonly icon_key: String
extern readonly faded: Bool

export component Main() {
    sprite &hero(
        w: 32px,
        h: 32px,
        texture: icon_key,
        opacity: faded ? 0.5 : 1.0,
    )
}
"#,
    );

    // Use a URI longer than SmolStr's 23-byte inline threshold so any stray
    // SmolStr::new / AssetUri::new / binding_path_str allocation is caught immediately.
    let long_key = "assets/rpg/inventory/legendary_greatsword_icon_v2.png";
    let uri = AssetUri::new(long_key).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let icon_key = store.path("icon_key");
    let faded = store.path("faded");
    assert!(store.set_texture_resolution(&uri, TextureResolution::Ready(TextureId(42))));
    assert!(store.set(icon_key, UiValue::from(long_key)));
    assert!(store.set(faded, false.into()));

    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[icon_key, faded]),
        )
        .unwrap();
    // Warm up one flush so scratch buffers and caches are already sized.
    assert!(store.set(faded, true.into()));
    mount.flush(&mut tree, &mut store).unwrap();

    let measured = allocation_counter::measure(|| {
        for step in 0..8 {
            assert!(store.set(faded, UiValue::Bool(step % 2 == 1)));
            mount.flush(&mut tree, &mut store).unwrap();
        }
    });
    assert_eq!(
        measured.bytes_total, 0,
        "steady-state re-projection of an unchanged dynamic texture key must allocate 0 bytes: {measured:?}"
    );
}
