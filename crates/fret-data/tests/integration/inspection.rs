use fret_compiler::{CompileOptions, HostTypes, MemoryPackageFs, compile_package};
use fret_core::{
    InputEvent, NodeId, NodeKind, PseudoState, UiTree,
    layout::{DisplayMode, LayoutPass, ViewportMetrics},
    paint::{PaintCache, extract_draw_list},
    runtime::ModRuntimeState,
    text::TextLayoutCache,
};
use fret_loader::MountProfile;
use fret_render::{DrawCmd, DrawList, MaterialId};

use fret_data::{
    DataStore, PathPrivacy, UiValue,
    runtime::{BundleMaterialBinding, BundleMountOptions, FretBundle, ModArchive},
    schema::{UniformDescriptor, UniformType},
};

fn app_and_mod(source: &str, patch: &str) -> (FretBundle, ModArchive, HostTypes) {
    let mut fs = MemoryPackageFs::new();
    for (name, source) in [
        ("fret.toml", "[workspace]\nmembers = ['host', 'patch']\n"),
        (
            "host/fret.toml",
            "[package]\nname = 'inspection_app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[exports]\n'.' = 'src/main.fret'\n",
        ),
        ("host/src/main.fret", source),
        (
            "patch/fret.toml",
            "[package]\nname = 'inspection_patch'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/main.fret'\n[mod]\ntarget = 'inspection_app'\ntarget_version = '>=1.0, <2.0'\n",
        ),
        ("patch/src/main.fret", patch),
    ] {
        fs.insert_text(name, source);
    }
    let app = compile_package(&fs, "host", None, &CompileOptions::default());
    let app_bytes = app.fretb.unwrap_or_else(|| panic!("{:?}", app.diagnostics));
    let bundle = FretBundle::from_fretb(&app_bytes, &MountProfile::default()).unwrap();
    let patch = compile_package(
        &fs,
        "patch",
        None,
        &CompileOptions::default().with_pack_mod(true),
    );
    let bytes = patch
        .fretpak
        .unwrap_or_else(|| panic!("{:?}", patch.diagnostics));
    (
        bundle,
        ModArchive::from_fretpak(&bytes, &MountProfile::default()).unwrap(),
        app.host_types,
    )
}

#[test]
fn unseeded_externs_follow_the_selected_entry_and_distinguish_explicit_null() {
    let (bundle, _, _) = app_and_mod(
        r#"@fret(1)
extern readonly title: String = "host.title"
extern readonly hint: String? = "host.hint"
extern readonly other: String = "other"
component Child() { text(hint ?? title) }
export component App() { col as export part root { Child(); Child() } }
export component Other() { text(other) }
"#,
        "@fret(1)\n@mod override App { part root { opacity: 0.8 } }",
    );
    let mut store = DataStore::new();
    let title = store.path("host.title");
    let missing = bundle.unseeded_externs("App", &store).unwrap();
    assert_eq!(missing.len(), 2);
    assert_eq!(missing[0].name(), "host.hint");
    assert!(missing[0].is_nullable());
    assert_eq!(missing[1].name(), "host.title");
    assert!(missing[1].is_required());
    assert_eq!(missing[1].type_id(), fret_loader::TY_STRING_ID);
    assert!(store.find_path("host.hint").is_none());
    assert_eq!(
        bundle.unseeded_externs("Other", &store).unwrap()[0].name(),
        "other"
    );
    let hint = store.path("host.hint");
    let mut tree = UiTree::new();
    let mount = bundle
        .mount(
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[title, hint]),
        )
        .unwrap();
    assert_eq!(mount.unseeded_externs(&store).unwrap(), missing);
    let _ = store.set(hint, UiValue::Null);
    assert_eq!(mount.unseeded_externs(&store).unwrap(), &missing[1..]);
    assert!(store.set(title, "Title".into()));
    assert!(mount.unseeded_externs(&store).unwrap().is_empty());
    let foreign_store = DataStore::new();
    assert!(mount.unseeded_externs(&foreign_store).is_err());
}

#[test]
fn unseeded_externs_traces_global_computed_isolates_context_and_checks_virtual_adapters() {
    use std::sync::Arc;

    use fret_data::{
        ValueKey,
        patch::{
            VirtualAdapterError, VirtualAdapters, VirtualAxis, VirtualAxisSize, VirtualAxisWindow,
            VirtualKeyOracle, VirtualRevision, VirtualWindowItem, VirtualWindowSnapshot,
        },
    };

    #[derive(Debug)]
    struct SingleRowOracle(VirtualRevision);

    impl VirtualKeyOracle for SingleRowOracle {
        fn revision(&self) -> VirtualRevision {
            self.0
        }

        fn key_at(
            &self,
            revision: VirtualRevision,
            axis: VirtualAxis,
            index: usize,
        ) -> Result<Option<ValueKey>, VirtualAdapterError> {
            Ok(
                (revision == self.0 && axis == VirtualAxis::Row && index == 0)
                    .then_some(ValueKey::I64(0)),
            )
        }

        fn index_of(
            &self,
            revision: VirtualRevision,
            axis: VirtualAxis,
            key: &ValueKey,
        ) -> Result<Option<usize>, VirtualAdapterError> {
            Ok(
                (revision == self.0 && axis == VirtualAxis::Row && *key == ValueKey::I64(0))
                    .then_some(0),
            )
        }
    }

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly via_computed: String = "host.via_computed"
extern readonly unrelated_state_ext: String = "host.unrelated_state_ext"
extern readonly rows: VirtualAdapter<Int> = "host.rows"
state unrelated_global: String = unrelated_state_ext
computed derived_mid: String = via_computed
computed derived_title: String = derived_mid
context theme_name: String
component ContextReader() {
    consume theme_name as name: String = "default"
    text(name)
}
export component ComputedEntry() {
    text(derived_title)
}
export component ContextOnly() {
    col {
        provide theme_name: "dark"
        ContextReader()
    }
}
export component UnrelatedStateEntry() {
    text(unrelated_global)
}
export component VirtualEntry(show: Bool = false) {
    scroll_view(w: 120dp, h: 60dp) {
        if show {
            for item in @virtual(rows, extent: 20dp, capacity: 4, overscan: 0) {
                text(f"{item}")
            }
        }
    }
}
"#,
    )
    .unwrap();

    let mut store = DataStore::new();
    // A-P2-1: global computed chain transitively traces extern dependencies.
    let computed_missing = bundle.unseeded_externs("ComputedEntry", &store).unwrap();
    assert_eq!(computed_missing.len(), 1);
    assert_eq!(computed_missing[0].name(), "host.via_computed");
    assert!(!computed_missing[0].is_virtual_adapter());

    // A-P2-2: OP_LOAD_CONTEXT slot must not index into global state slots.
    assert!(
        bundle
            .unseeded_externs("ContextOnly", &store)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        bundle
            .unseeded_externs("UnrelatedStateEntry", &store)
            .unwrap()[0]
            .name(),
        "host.unrelated_state_ext"
    );

    // A-P2-3: VirtualAdapter externs are validated against VirtualAdapters, not DataStore.
    let fake_store_path = store.path("host.rows");
    assert!(store.set(fake_store_path, "not-an-adapter".into()));
    let missing_virtual = bundle.unseeded_externs("VirtualEntry", &store).unwrap();
    assert_eq!(missing_virtual.len(), 1);
    assert_eq!(missing_virtual[0].name(), "host.rows");
    assert!(missing_virtual[0].is_virtual_adapter());

    let mut adapters = VirtualAdapters::default();
    assert_eq!(
        bundle
            .unseeded_externs_with_adapters("VirtualEntry", &store, &adapters)
            .unwrap(),
        missing_virtual
    );
    let revision = VirtualRevision {
        generation: 1,
        revision: 1,
    };
    let snapshot = VirtualWindowSnapshot::new(
        revision,
        Arc::new(SingleRowOracle(revision)),
        VirtualAxisWindow {
            count: 1,
            visible: 0..1,
            sticky: Vec::new(),
            pinned: Vec::new(),
            sizes: VirtualAxisSize::Fixed(20.0),
        },
        None,
        [VirtualWindowItem {
            row: 0,
            column: None,
            value: UiValue::I64(1),
            fields: Vec::new(),
        }],
    )
    .unwrap();
    adapters.insert("host.rows", snapshot).unwrap();
    assert!(
        bundle
            .unseeded_externs_with_adapters("VirtualEntry", &store, &adapters)
            .unwrap()
            .is_empty()
    );

    let mut tree = UiTree::new();
    let mount_without = bundle
        .mount(
            "VirtualEntry",
            &mut tree,
            &mut store,
            BundleMountOptions::default(),
        )
        .unwrap();
    assert_eq!(
        mount_without.unseeded_externs(&store).unwrap(),
        missing_virtual
    );

    let mut tree_with = UiTree::new();
    let mount_with = bundle
        .mount(
            "VirtualEntry",
            &mut tree_with,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    assert!(mount_with.unseeded_externs(&store).unwrap().is_empty());

    // A-P2-4: MountedBundle::unseeded_externs rejects a foreign DataStore.
    let other_store = DataStore::new();
    assert!(mount_with.unseeded_externs(&other_store).is_err());
}

#[test]
fn style_trace_follows_visual_projection_mods_and_runtime_redaction() {
    let (bundle, archive, _) = app_and_mod(
        r#"@fret(1)
extern readonly alpha: Number = "alpha"
extern readonly rows: List<Number> = "rows"
component Probe(inout level: Number = state(0.0)) {
    out result: Number = level
    frame &backed(opacity: level)
}
skin Fade {
    opacity: 0.5
    when .hover { opacity: 0.625 }
}
export component App() {
    col &content {
        button &trigger(w: 60dp, h: 20dp)
        Probe &probe(level: alpha)
        frame &via_port(opacity: &probe.result)
        for item, index in rows key index {
            frame(opacity: item, z_index: index)
        }
        frame &sample(w: 60dp, h: 20dp, skin: Fade, border_color: with_alpha(#fff, ratio(alpha)))
            @visual_from(&trigger, .hover, .focus_visible) as export part sample: Skin<Paint> {
            when .focus_visible { opacity: alpha }
        }
    }
}"#,
        "@fret(1)\n@mod override App { part sample { when .hover { opacity: 0.875 } } }",
    );

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let alpha = store.path("alpha");
    let rows = store.path("rows");
    assert!(store.set(alpha, 0.75.into()));
    assert!(store.set(rows, UiValue::List([0.625.into()].into())));
    let paths: Vec<_> = (0..2)
        .map(|index| {
            let hash = bundle
                .host_bus()
                .unwrap()
                .extern_slot(index)
                .unwrap()
                .key_hash();
            if hash == fret_loader::blake3_64(b"alpha") {
                alpha
            } else {
                rows
            }
        })
        .collect();
    let mut mount = bundle
        .mount(
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with(|o| o.package = Some("inspection_app"))
                .with_extern_paths(&paths),
        )
        .unwrap();
    let sample = mount.named_node("sample").unwrap();
    let trigger = mount.named_node("trigger").unwrap();
    let opacity = |mount: &fret_data::runtime::MountedBundle, tree: &UiTree, store: &DataStore| {
        mount
            .style_trace(tree, store, sample)
            .unwrap()
            .find(|(name, ..)| *name == "opacity")
            .map(|(_, value, origin, dependencies)| (value.cloned(), origin, dependencies))
            .unwrap()
    };

    assert!(mount.style_trace(&tree, &store, sample).is_none());
    mount
        .inspect_style(&mut tree, &store, Some(sample))
        .unwrap();
    assert_eq!(
        opacity(&mount, &tree, &store),
        (Some(0.5.into()), "skin", vec![])
    );
    let actual = tree.pseudo_state(trigger);
    assert!(
        mount
            .force_pseudo(&mut tree, &store, trigger, Some(PseudoState::HOVERED))
            .unwrap()
    );
    assert_eq!(tree.pseudo_state(trigger), actual);
    assert_eq!(tree.style(sample).unwrap().opacity, 0.625);
    let layer = mount
        .mount_mod(&archive, &mut tree, &mut store)
        .unwrap()
        .id
        .unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        opacity(&mount, &tree, &store),
        (Some(0.875.into()), "mod", vec![])
    );
    assert!(
        mount
            .force_pseudo(&mut tree, &store, trigger, Some(PseudoState::FOCUS_VISIBLE))
            .unwrap()
    );
    assert_eq!(
        opacity(&mount, &tree, &store),
        (Some(UiValue::F64(0.75)), "inline", vec![alpha])
    );
    assert!(store.set_privacy(alpha, PathPrivacy::Secret));
    assert_eq!(tree.mod_runtime_state(layer), Some(ModRuntimeState::Active));
    assert_eq!(mount.active_property(&store, sample, "border_color"), None);
    assert_eq!(
        opacity(&mount, &tree, &store),
        (None, "inline", vec![alpha])
    );
    let backing = mount.named_node("probe").unwrap();
    let port = mount.named_node("via_port").unwrap();
    let row = tree.children(mount.named_node("content").unwrap())[3];
    for (id, property, path, expected) in [
        (backing, "opacity", alpha, UiValue::F64(0.75)),
        (port, "opacity", alpha, UiValue::F64(0.75)),
        (row, "opacity", rows, UiValue::F64(0.625)),
        (row, "z_index", rows, UiValue::I64(0)),
    ] {
        mount.inspect_style(&mut tree, &store, Some(id)).unwrap();
        assert!(
            store.set_privacy(path, PathPrivacy::Public)
                || store.privacy(path) == Some(PathPrivacy::Public)
        );
        assert_eq!(mount.active_property(&store, id, property), Some(&expected));
        assert!(store.set_privacy(path, PathPrivacy::Secret));
        assert_eq!(mount.active_property(&store, id, property), None);
        let (_, value, _, reads) = mount
            .style_trace(&tree, &store, id)
            .unwrap()
            .find(|(name, ..)| *name == property)
            .unwrap();
        assert!(reads.contains(&path));
        assert_eq!(value, None);
    }
    assert!(
        mount
            .force_pseudo(&mut tree, &store, trigger, None)
            .unwrap()
    );
    assert_eq!(tree.style(sample).unwrap().opacity, 0.5);
    mount.inspect_style(&mut tree, &store, None).unwrap();
    assert!(mount.style_trace(&tree, &store, sample).is_none());
}

#[test]
fn forced_visibility_and_mod_usage_do_not_change_live_input_or_quotas() {
    let (bundle, archive, _) = app_and_mod(
        r#"@fret(1)
export component Card() {
    frame &paint(w: 30dp, h: 20dp) as export part paint: Skin<Paint, Composite>
}
export component App() {
    col {
        text_input &edit(value: "original", w: 160dp, h: 32dp) {
            when .hover { display: .none }
        }
        Card &first()
        Card &second()
    }
}"#,
        r#"@fret(1)
@mod override Card {
    part paint { when .hover { backdrop_blur: 4dp; opacity: 0.75 } }
}"#,
    );
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = bundle
        .mount(
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with(|o| o.package = Some("inspection_app")),
        )
        .unwrap();
    let layer = mount
        .mount_mod(&archive, &mut tree, &mut store)
        .unwrap()
        .id
        .unwrap();
    let [edit, first, second] =
        ["edit", "first", "second"].map(|name| mount.named_node(name).unwrap());
    mount.flush(&mut tree, &mut store).unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 100.0])));
    assert!(tree.set_focus_in(mount.root(), edit));
    assert!(
        tree.dispatch(
            mount.root(),
            InputEvent::TextCommit(" draft".into()),
            Default::default()
        )
        .consumed
    );
    let draft = tree.text_edit(edit).unwrap().draft().to_owned();
    for node in [edit, first, second] {
        assert!(
            mount
                .force_pseudo(&mut tree, &store, node, Some(PseudoState::HOVERED))
                .unwrap()
        );
    }
    assert_eq!(tree.style(edit).unwrap().display_mode, DisplayMode::Auto);
    assert_eq!(tree.style(first).unwrap().opacity, 0.75);
    assert_eq!(tree.mod_runtime_state(layer), Some(ModRuntimeState::Active));
    mount.flush(&mut tree, &mut store).unwrap();
    for node in [edit, first, second] {
        assert!(mount.force_pseudo(&mut tree, &store, node, None).unwrap());
    }
    assert!(tree.is_text_editing(edit));
    assert_eq!(tree.focused(), Some(edit));
    assert_eq!(tree.text_edit(edit).unwrap().draft(), draft);
    assert_eq!(tree.style(first).unwrap().opacity, 1.0);
    assert_eq!(tree.mod_runtime_state(layer), Some(ModRuntimeState::Active));
    assert!(tree.check_mod_frame_quotas().is_empty());
    for node in [first, second] {
        tree.set_pseudo_state(node, PseudoState::HOVERED, true);
    }
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.mod_runtime_state(layer),
        Some(ModRuntimeState::Quarantined)
    );
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.mod_runtime_state(layer),
        Some(ModRuntimeState::RolledBack)
    );
}

fn material_binding(store: &mut DataStore, name: &str, id: MaterialId) -> BundleMaterialBinding {
    let path = store.path(name);
    assert!(store.set(path, 0.into()));
    let fields = [("z", 0), ("a", 4)].map(|(name, offset)| UniformDescriptor {
        name: name.into(),
        kind: UniformType::Float,
        offset,
        required: true,
        semantic: None,
        default: None,
    });
    let binding = BundleMaterialBinding::new(name, path, &fields).unwrap();
    let generation = store
        .material_registry_mut()
        .register(id, binding.layout().clone())
        .unwrap();
    assert!(store.set_registered_material(path, id, generation).unwrap());
    binding
}

fn material_draws(tree: &mut UiTree, root: NodeId) -> Vec<(MaterialId, [f32; 2])> {
    tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 100.0])));
    let mut draw = DrawList::new();
    extract_draw_list(
        tree,
        root,
        &mut TextLayoutCache::new(),
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    draw.commands()
        .iter()
        .filter_map(|command| {
            let DrawCmd::CustomMaterial {
                material, payload, ..
            } = command
            else {
                return None;
            };
            let bytes = draw.material_payload(*payload).unwrap();
            Some((
                *material,
                [0, 4].map(|offset| {
                    f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
                }),
            ))
        })
        .collect()
}

#[test]
fn mod_material_uses_composite_capability_and_keeps_the_app_fallback() {
    let (app, patch, types) = app_and_mod(
        r#"@fret(1)
struct Params { z: Number, a: Number }
export component App() {
    let params: Params = {a: 1.0, z: 2.0}
    frame &sample(w: 100dp, h: 40dp) as export part sample: Skin<Composite>
        @material("base", params: params) {}
}"#,
        r#"@fret(1)
struct Params { z: Number, a: Number }
const params: Params = {a: 3.0, z: 4.0}
@mod override App {
    part sample { @material("override", params: params) }
}"#,
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [original, override_id] = [MaterialId(17), MaterialId(18)];
    let materials = [
        material_binding(&mut store, "base", original),
        material_binding(&mut store, "override", override_id),
    ];
    let (&ty, record) = types
        .nominal
        .iter()
        .find(|(_, ty)| {
            ty.kind() == fret_loader::NominalTypeKind::Struct
                && ty
                    .members()
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .eq(["z", "a"])
        })
        .unwrap();
    let fields: Vec<_> = record
        .members()
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    let mut mount = app
        .mount(
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with(|o| o.package = Some("inspection_app"))
                .with_materials(&materials)
                .with_record_fields(&[(ty, &fields)]),
        )
        .unwrap();
    let root = mount.root();
    assert_eq!(material_draws(&mut tree, root), [(original, [2.0, 1.0])]);
    let layer = mount
        .mount_mod(&patch, &mut tree, &mut store)
        .unwrap()
        .id
        .unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(material_draws(&mut tree, root), [(override_id, [4.0, 3.0])]);
    for contrast in [true, false] {
        let view = fret_core::layout::ViewportMetrics::new([240., 120.]);
        mount.set_surface_environment(
            fret_data::SurfaceEnvironment::new(view, 1., 1.)
                .with(|env| env.high_contrast = contrast),
        );
        mount.flush(&mut tree, &mut store).unwrap();
        let expected = if contrast {
            (original, [2., 1.])
        } else {
            (override_id, [4., 3.])
        };
        assert_eq!(material_draws(&mut tree, root), [expected]);
    }
    let path = store.find_path("override").unwrap();
    assert!(store.set(path, 0.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(material_draws(&mut tree, root), [(original, [2.0, 1.0])]);
    let wrong_layout = BundleMaterialBinding::new(
        "override",
        path,
        &[UniformDescriptor {
            name: "a".into(),
            kind: UniformType::Float,
            offset: 0,
            required: true,
            semantic: None,
            default: None,
        }],
    )
    .unwrap();
    let generation = store
        .material_registry_mut()
        .register(override_id, wrong_layout.layout().clone())
        .unwrap();
    assert!(
        store
            .set_registered_material(path, override_id, generation)
            .unwrap()
    );
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(material_draws(&mut tree, root), [(original, [2.0, 1.0])]);
    assert!(mount.unmount_mod(layer, &mut tree).unwrap());
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(material_draws(&mut tree, root), [(original, [2.0, 1.0])]);
}

#[test]
fn reopened_row_clears_a_now_pending_material_projection() {
    use fret_data::patch::MountOptions;

    let app = fret_data::parse_blueprint(
        r#"@fret(1)
extern readonly rows: List<Int>
keyframes leave { to { opacity: 0.0 } }
export component App() {
    col &list {
        for item in rows key item {
            frame(w: 100dp, h: 24dp, bg: #fff)
                @material("ink", params: {a: 1.0, z: 2.0})
                @animation(frames: leave, track: "leave", duration: 1s, phase: .exit) {}
        }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let rows = store.path("rows");
    let one = UiValue::List([UiValue::I64(1)].into());
    assert!(store.set(rows, one.clone()));
    let material_id = MaterialId(17);
    let binding = material_binding(&mut store, "ink", material_id);
    let mut mount = app
        .compile(&[])
        .unwrap()
        .mount_with_admission(
            &mut tree,
            &mut store,
            "App",
            MountOptions::default().with_materials(vec![binding]),
        )
        .unwrap();
    let root = mount.root();
    let list = mount.named_node("list").unwrap();
    let row = tree.children(list)[0];
    assert_eq!(material_draws(&mut tree, root), [(material_id, [2.0, 1.0])]);
    assert!(store.set(rows, UiValue::List([].into())));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.is_exiting_snapshot(row));
    assert!(tree.tick_animations(0.25));
    let path = store.find_path("ink").unwrap();
    assert!(store.set(path, 0.into()));
    assert!(store.set(rows, one));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(list), [row]);
    assert!(!tree.is_exiting_snapshot(row));
    assert_eq!(tree.kind(row), Some(&NodeKind::Box));
    assert!(material_draws(&mut tree, root).is_empty());
}
