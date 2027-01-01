use fret_core::{
    UiTree, UiValue,
    layout::{AxisSizing, LayoutPass, Length, ViewportMetrics},
};
use fret_data::{
    ColorScheme, DataStore, SurfaceEnvironment, ValueKey,
    patch::{VirtualAdapterSnapshot, VirtualAdapters, VirtualRowSize},
    runtime::{BundleMountOptions, FretBundle},
};

fn environment(width: f32, height: f32) -> SurfaceEnvironment {
    SurfaceEnvironment::new(ViewportMetrics::new([width, height]), 1., 1.)
}

#[test]
fn dashboard_resize_projects_only_the_two_viewport_readers() {
    let bundle = FretBundle::compile_single_module(
        r##"@fret(1)
extern readonly rows: List<Int>
extern readonly progress: Number
skin Label { font_size: 14px; letter_spacing: 1px }
export component Main() {
    row(w: 100vw, h: 100vh) {
        col &table {
            for item in rows key item {
                row(border_bottom: { width: 1px, color: #eee }) {
                    text(f"{item}", skin: Label)
                    frame(w: 1px * progress, h: clamp(1px, 2px, 3px))
                }
            }
        }
        frame &responsive(w: 25vw, border_width: 1vw)
    }
}"##,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = [store.path("rows"), store.path("progress")];
    assert!(store.set(
        paths[0],
        (0..200).map(UiValue::I64).collect::<Vec<_>>().into()
    ));
    assert!(store.set(paths[1], UiValue::F64(30.)));
    let initial = environment(1280., 800.);
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&paths)
                .with_environment(initial),
        )
        .unwrap();
    let table = mount.named_node("table").unwrap();
    let responsive = mount.named_node("responsive").unwrap();
    for (env, count) in [
        (environment(1200., 720.), 2),
        (initial, 2),
        (environment(1280., 720.), 1),
    ] {
        mount.set_surface_environment(env);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.last_flush_node_count(), count);
        assert_eq!(
            tree.style(responsive).unwrap().border_width,
            env.viewport.size()[0] / 100.
        );
        assert_eq!(tree.children(table).len(), 200);
    }
    assert!(store.set(paths[1], UiValue::F64(42.)));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mount.last_flush_node_count(), 200);
    for &row in tree.children(table) {
        let bar = tree.children(row)[1];
        assert_eq!(
            tree.style(bar).unwrap().w,
            Some(AxisSizing::Length(Length::Px(42.)))
        );
    }
}

#[test]
fn surface_units_and_preferences_follow_their_own_inputs() {
    let bundle = FretBundle::compile_single_module(r##"@fret(1)
tokens Palette { label: TextStyle = { font_size: 10dp } }
theme large for Palette { label = { font_size: 18px } }
skin Label { text_style: $Palette.label }
keyframes fade { from { opacity: 0.25 } to { opacity: 0.75 } }
export component Main() {
    col {
        text &fixed("fixed", font_size: 14px)
        text &label("label", skin: Label) @theme(apply: $env.prefers_high_contrast ? large : Palette)
        text &mixed("mixed", font_size: 1rem + 2dp)
        frame &rule(border_width: 2dp)
        frame &scheme(opacity: $env.color_scheme == .dark ? 0.25 : 0.5)
        frame &glass(backdrop_blur: 6px)
        frame &motion @animation(track: "fade", frames: fade, duration: 1s, fill: .forwards)
    }
}"##).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut env = environment(800., 600.).with(|e| e.color_scheme = Some(ColorScheme::Light));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_environment(env),
        )
        .unwrap();
    let [fixed, label, mixed, rule, scheme, glass, motion] = [
        "fixed", "label", "mixed", "rule", "scheme", "glass", "motion",
    ]
    .map(|name| mount.named_node(name).unwrap());
    for (next, expected) in [
        (
            env.with(|e| {
                e.dpi = 2.;
                e.scale = 2.;
            }),
            0,
        ),
        (env.with_hud_scale(2.), 3),
        (env.with_hud_scale(2.).with_font_scale(1.5), 1),
    ] {
        env = next;
        mount.set_surface_environment(env);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.last_flush_node_count(), expected);
        tree.layout(LayoutPass::new(env.viewport));
        assert_eq!(tree.effective_font_size(fixed), Some(Length::Px(14.)));
        assert_eq!(
            tree.effective_font_size(label),
            Some(Length::Px(10. * env.hud_scale))
        );
        assert_eq!(
            tree.effective_font_size(mixed),
            Some(Length::Px(
                env.viewport.root_font_size() + 2. * env.hud_scale
            ))
        );
        assert_eq!(tree.style(rule).unwrap().border_width, 2. * env.hud_scale);
    }
    env.color_scheme = Some(ColorScheme::Dark);
    env.reduced_motion = Some(true);
    env.high_contrast = true;
    env.reduced_transparency = true;
    mount.set_surface_environment(env);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mount.last_flush_node_count(), 4);
    tree.layout(LayoutPass::new(env.viewport));
    assert_eq!(tree.effective_font_size(label), Some(Length::Px(18.)));
    assert_eq!(tree.style(scheme).unwrap().opacity, 0.25);
    assert_eq!(tree.style(glass).unwrap().backdrop_blur, 0.);
    assert_eq!(tree.style(motion).unwrap().opacity, 0.75);
    assert!(!tree.animation_running(motion));
    mount.set_surface_environment(env.with_hud_scale(1.));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mount.last_flush_node_count(), 2);
}

#[test]
fn query_and_virtual_table_watches_survive_argument_growth() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
extern readonly levels: KeyedTable<Int, Number>
extern readonly rows: VirtualAdapter<Int>
component Label(id: Int) { text(f"{id}", opacity: lookup(levels, id) ?? 1.0) }
component Item(value: Int) { Label(id: value) }
component Sample(level: Number) { frame(opacity: level) }
export component Main() {
    col {
        col &host(w: 120px, h: 40px) @container(axis: .inline) {
            frame &query(w: 10px, h: 10px) { when container.w > 100dp { w: 42px } }
        }
        Sample &sample(level: lookup(levels, 999) ?? 1.0)
        scroll_view &list(w: 100px, h: 40px) {
            for item in @virtual(rows, extent: 20px, capacity: 2, overscan: 0) { Item(value: item) }
        }
        col &table { for item in items key item { Item(value: item) } }
    }
}"#,
    )
    .unwrap();
    let snapshot = |revision, range| {
        VirtualAdapterSnapshot::new(
            1,
            revision,
            (700..704)
                .map(|id| (ValueKey::U64(id), UiValue::I64(id as i64)))
                .collect(),
            range,
            VirtualRowSize::Fixed(20.),
        )
        .unwrap()
        .with_order_revision(1)
    };
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(1, 0..2)).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = [store.path("items"), store.path("levels")];
    let items = |count| UiValue::from((0..count).map(UiValue::I64).collect::<Vec<_>>());
    assert!(store.set(paths[0], items(10)));
    let levels = store.create_keyed_table();
    store.set_keyed_table(paths[1], levels).unwrap();
    let mut env = environment(800., 600.);
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&paths)
                .with_environment(env)
                .with_virtual_adapters(&adapters),
        )
        .unwrap();
    let [query, sample, list, table] =
        ["query", "sample", "list", "table"].map(|name| mount.named_node(name).unwrap());
    tree.layout(LayoutPass::new(env.viewport));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.bounds(query).unwrap().width, 42.);
    let survivor = tree.children(table)[0];
    for (revision, count, added, start, density) in
        [(2, 100, 90, 2, 2.), (3, 5, 0, 0, 1.), (4, 250, 245, 2, 2.)]
    {
        assert!(store.set(paths[0], items(count)));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.last_flush_node_count(), added);
        assert_eq!(tree.children(table)[0], survivor);
        assert_eq!(tree.children(table).len(), count as usize);
        env = env.with_hud_scale(density);
        mount.set_surface_environment(env);
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(LayoutPass::new(env.viewport));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.bounds(query).unwrap().width,
            if density == 1. { 42. } else { 10. }
        );
        mount
            .set_virtual_adapter(
                &mut tree,
                &mut store,
                "rows",
                snapshot(revision, start..start + 2),
            )
            .unwrap();
        let active = tree.children(list)[0];
        let id = 700 + start as i64;
        assert_eq!(tree.text_content(active).unwrap().as_str(), id.to_string());
        let opacity = revision as f64 / 8.;
        for key in [id, 999, count - 1] {
            store
                .upsert_keyed_entry(levels, key.into(), UiValue::F64(opacity))
                .unwrap();
        }
        mount.flush(&mut tree, &mut store).unwrap();
        for node in [active, sample, *tree.children(table).last().unwrap()] {
            assert_eq!(tree.style(node).unwrap().opacity, opacity as f32);
        }
        assert_eq!(tree.style(survivor).unwrap().opacity, 1.);
    }
}

#[test]
fn forwarded_text_style_uses_the_consumers_surface_units() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
tokens Palette { label: TextStyle = { font_size: 12px } }
theme dense for Palette { label = { font_size: 10dp } }
component Label(s: TextStyle) { text("label", text_style: s) }
component Forward(s: TextStyle) { Label(s: s) }
export component Main() {
    col {
        Forward &fixed(s: $Palette.label)
        col &scope @theme(apply: dense) { Forward(s: $Palette.label) }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let env = environment(800., 600.);
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_environment(env),
        )
        .unwrap();
    let fixed = mount.named_node("fixed").unwrap();
    let label = tree.children(mount.named_node("scope").unwrap())[0];
    for scale in [2., 1.] {
        mount.set_surface_environment(env.with_hud_scale(scale));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.last_flush_node_count(), 1);
        tree.layout(LayoutPass::new(env.viewport));
        assert_eq!(tree.effective_font_size(fixed), Some(Length::Px(12.)));
        assert_eq!(
            tree.effective_font_size(label),
            Some(Length::Px(10. * scale))
        );
    }
}

#[test]
fn same_node_dynamic_theme_updates_command_context_on_the_same_flush() {
    use fret_core::{ContextLookup, SeatId};

    let source = r#"@fret(1)
extern readonly switched: Bool
tokens Palette { enabled: Bool = true }
theme warm for Palette { enabled = true }
theme cool for Palette { enabled = false }
export component Main() {
    col &host @theme(apply: switched ? cool : warm) {
        command_context { entity: $Palette.enabled }
        row &child(focus_mode: .all) {}
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let switched = store.path("switched");
    assert!(store.set(switched, false.into()));
    let extern_paths = [switched];
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&extern_paths),
        )
        .unwrap();
    let root = mount.root();
    let child = mount.named_node("child").unwrap();
    let entity = |tree: &UiTree| {
        tree.capture_command_context(root, SeatId::PRIMARY, Some(child))
            .unwrap()
            .slot_typed("entity", UiValue::as_bool)
    };
    assert_eq!(entity(&tree), ContextLookup::Found(true));

    assert!(store.set(switched, true.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(entity(&tree), ContextLookup::Found(false));

    assert!(store.set(switched, false.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(entity(&tree), ContextLookup::Found(true));
}
