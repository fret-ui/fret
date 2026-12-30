use fret_core::layout::{AxisSizing, LayoutPass, Length, ViewportMetrics};
use fret_core::{NodeId, UiTree};
use fret_data::runtime::{BundleMountOptions, FretBundle};
use fret_data::{DataStore, SurfaceEnvironment, UiValue};
use fret_render::Color;

fn background(tree: &UiTree, node: NodeId) -> Color {
    tree.style(node).unwrap().background
}

const RED: Color = Color::from_linear(1.0, 0.0, 0.0, 1.0);
const BLUE: Color = Color::from_linear(0.0, 0.0, 1.0, 1.0);
const GREEN: Color = Color::from_linear(0.0, 1.0, 0.0, 1.0);

#[test]
fn contrast_alias_resolves_after_inherited_theme_overrides() {
    let bundle = FretBundle::compile_single_module(r##"@fret(1)
tokens Palette {
    accent: Color = #000000
    paint: Color = #ffffff
}
theme contrast for Palette { paint = $Palette.accent }
theme red_contrast for Palette extends contrast { accent = #ff0000 }
theme blue_contrast for Palette extends contrast { accent = #0000ff }
extern readonly cool: Bool
export component Main() {
    col @theme(apply: $env.prefers_high_contrast ? (cool ? blue_contrast : red_contrast) : Palette) {
        row &swatch(bg: $Palette.paint)
    }
}
"##).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let cool = store.path("cool");
    assert!(store.set(cool, UiValue::Bool(false)));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[cool]),
        )
        .unwrap();
    let swatch = mount.named_node("swatch").unwrap();
    let mut environment = SurfaceEnvironment::new(ViewportMetrics::new([240.0, 120.0]), 1.0, 1.0);
    assert_eq!(background(&tree, swatch), Color::WHITE);

    environment.high_contrast = true;
    mount.set_surface_environment(environment);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(background(&tree, swatch), RED);
    assert!(store.set(cool, UiValue::Bool(true)));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(background(&tree, swatch), BLUE);
    environment.high_contrast = false;
    mount.set_surface_environment(environment);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(background(&tree, swatch), Color::WHITE);
}

#[test]
fn state_initializers_read_tokens_in_their_component_entry_scope() {
    let bundle = FretBundle::compile_single_module(
        r##"@fret(1)
tokens Palette { ink: Color = #000000 }
theme warm for Palette { ink = #ff0000 }
theme cool for Palette { ink = #0000ff }
component Chip() {
    state paint: Color = $Palette.ink
    row(bg: paint)
}
export component Main() {
    col @theme(apply: warm) { Chip &warm_chip() }
    col @theme(apply: cool) { Chip &cool_chip() }
}
"##,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    assert_eq!(
        background(&tree, mount.named_node("warm_chip").unwrap()),
        RED
    );
    assert_eq!(
        background(&tree, mount.named_node("cool_chip").unwrap()),
        BLUE
    );
}

#[test]
fn switching_sibling_themes_updates_only_their_lexical_readers() {
    let bundle = FretBundle::compile_single_module(
        r##"@fret(1)
tokens Palette { accent: Color = #000000 }
theme warm for Palette { accent = #ff0000 }
theme cool for Palette { accent = #0000ff }
theme bright for Palette { accent = #ffffff }
extern readonly left_bright: Bool
extern readonly right_bright: Bool
extern readonly show_right: Bool
export component Main() {
    col @theme(apply: left_bright ? bright : warm) { row &left(bg: $Palette.accent) }
    col @theme(apply: right_bright ? bright : cool) {
        row &right { when (show_right) { bg: $Palette.accent } }
    }
    row &base(bg: $Palette.accent)
}
"##,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = ["left_bright", "right_bright", "show_right"].map(|name| store.path(name));
    let [left_bright, right_bright, show_right] = paths;
    for path in paths {
        assert!(store.set(path, UiValue::Bool(false)));
    }
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&paths),
        )
        .unwrap();
    let [left, right, base] = ["left", "right", "base"].map(|name| mount.named_node(name).unwrap());
    assert_eq!(background(&tree, left), RED);
    assert_eq!(background(&tree, base), Color::BLACK);

    assert!(store.set(show_right, UiValue::Bool(true)));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(background(&tree, right), BLUE);

    for (input, changed, sibling, sibling_color) in [
        (left_bright, left, right, BLUE),
        (right_bright, right, left, Color::WHITE),
    ] {
        tree.clear_dirty();
        let sibling_context = tree.node_theme_context(sibling);
        assert!(store.set(input, UiValue::Bool(true)));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(background(&tree, changed), Color::WHITE);
        assert_eq!(background(&tree, sibling), sibling_color);
        assert_eq!(tree.node_theme_context(sibling), sibling_context);
        assert_eq!(background(&tree, base), Color::BLACK);
        assert!(!tree.dirty_nodes().contains(&sibling));
        assert!(!tree.dirty_nodes().contains(&base));
    }
}

#[test]
fn portals_and_slots_follow_lexical_themes_across_mount_parents() {
    let bundle = FretBundle::compile_single_module(r##"@fret(1)
tokens Palette { accent: Color = #000000; span: Length = 36px }
theme caller for Palette { accent = #ff0000; span = 28px }
theme callee for Palette extends caller { accent = #00ff00 }
theme toolbar for Palette { accent = #0000ff }
theme bright for Palette extends caller { accent = #ffffff }
extern readonly highlight: Bool
component Panel() {
    col @theme(apply: callee) {
        row(bg: $Palette.accent, w: $Palette.span)
        slot body
        slot footer { row(bg: $Palette.accent) }
    }
}
export component Main() {
    col &surface(w: 240px, h: 120px) @portal_host(space: .local, clip: .panel, modal: .local) {
        col &scope @theme(apply: highlight ? bright : caller) {
            row &popup(w: $Palette.span, h: 10px, bg: $Palette.accent)
                @portal(to: &surface) @anchor_to(&opener, placement: .bottom_start, collision: .none)
            Panel &panel() { fill body { row(bg: $Palette.accent) } }
        }
        col @theme(apply: toolbar) {
            row &opener(w: 20px, h: 20px, bg: $Palette.accent)
        }
    }
}
"##).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let highlight = store.path("highlight");
    assert!(store.set(highlight, UiValue::Bool(false)));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[highlight]),
        )
        .unwrap();
    let [surface, popup, opener, panel] =
        ["surface", "popup", "opener", "panel"].map(|name| mount.named_node(name).unwrap());
    let [body, projected, fallback]: [_; 3] = tree.children(panel).try_into().unwrap();
    assert_eq!(tree.portal_host(popup).unwrap().panel(), surface);
    tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 120.0])));
    let anchor = tree.bounds(opener).unwrap();
    assert_eq!(
        tree.layer_placement(popup).unwrap().bounds.y,
        anchor.y + anchor.height
    );
    for (node, color) in [
        (body, GREEN),
        (fallback, GREEN),
        (projected, RED),
        (popup, RED),
        (opener, BLUE),
    ] {
        assert_eq!(background(&tree, node), color, "{node:?}");
    }
    assert_eq!(
        tree.style(body).unwrap().w,
        Some(AxisSizing::Length(Length::Px(28.0)))
    );
    assert_eq!(tree.style(projected).unwrap().w, None);

    assert!(store.set(highlight, UiValue::Bool(true)));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(panel), [body, projected, fallback]);
    for (node, color) in [
        (body, GREEN),
        (fallback, GREEN),
        (projected, Color::WHITE),
        (popup, Color::WHITE),
        (opener, BLUE),
    ] {
        assert_eq!(background(&tree, node), color, "{node:?}");
    }
}

#[test]
fn slot_fills_inherit_the_call_sites_theme() {
    let bundle = FretBundle::compile_single_module(
        r##"@fret(1)
tokens Palette { ink: Color = #000000 }
theme inside for Palette { ink = #00ff00 }
theme contrast for Palette { ink = #ffffff }
extern readonly high_contrast: Bool
component Panel() {
    col {
        col @theme(apply: inside) { slot body }
    }
}
export component Main() {
    col {
        Panel &themed() @theme(apply: high_contrast ? contrast : null) {
            fill body { row &themed_fill(bg: $Palette.ink) }
        }
        Panel() { fill body { row &ordinary_fill(bg: $Palette.ink) } }
    }
}
"##,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let contrast = store.path("high_contrast");
    assert!(store.set(contrast, true.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[contrast]),
        )
        .unwrap();
    let [themed, projected, ordinary] =
        ["themed", "themed_fill", "ordinary_fill"].map(|name| mount.named_node(name).unwrap());
    for (enabled, expected) in [(true, Color::WHITE), (false, Color::BLACK)] {
        assert_eq!(mount.named_node("themed_fill"), Some(projected));
        assert_eq!(
            tree.node_theme_scope(projected),
            tree.node_theme_scope(themed)
        );
        assert_eq!(background(&tree, projected), expected);
        assert_eq!(background(&tree, ordinary), Color::BLACK);
        if enabled {
            assert!(store.set(contrast, false.into()));
            mount.flush(&mut tree, &mut store).unwrap();
        }
    }
}

#[test]
fn slot_fills_inherit_the_retained_surface_roots_theme() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
tokens Density { span: Length = 20px }
theme handheld for Density { span = 30px }
theme internal for Density { span = 40px }
extern readonly small_screen: Bool
component Surface() {
    col @theme(apply: small_screen ? handheld : Density) {
        col @theme(apply: internal) { slot body }
    }
}
export component Main() {
    Surface &surface() {
        fill body { row &content(w: $Density.span, h: 10px) }
    }
}
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let small_screen = store.path("small_screen");
    assert!(store.set(small_screen, true.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[small_screen]),
        )
        .unwrap();
    let [surface, content] = ["surface", "content"].map(|name| mount.named_node(name).unwrap());
    for (handheld, width) in [(true, 30.0), (false, 20.0)] {
        assert_eq!(mount.named_node("content"), Some(content));
        assert_eq!(
            tree.node_theme_scope(content),
            tree.node_theme_scope(surface)
        );
        tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 40.0])));
        assert_eq!(tree.bounds(content).unwrap().width, width);
        if handheld {
            assert!(store.set(small_screen, false.into()));
            mount.flush(&mut tree, &mut store).unwrap();
        }
    }
}

#[test]
fn contrast_and_view_scale_stay_surface_local_with_explicit_density() {
    let bundle = FretBundle::compile_single_module(
        r##"@fret(1)
tokens Palette { ink: Color = #202020 }
theme contrast for Palette { ink = #ffffff }
tokens Density { control: Length = 36px }
theme compact for Density { control = 28px }
theme comfortable for Density { control = 40px }
component Controls() {
    col @theme(apply: $env.prefers_high_contrast ? contrast : Palette) {
        row &control(w: 10px * $view.hud_scale, h: $Density.control, bg: $Palette.ink)
        row &compact_control(h: $Density.control, bg: $Palette.ink) @theme(apply: compact)
    }
}
export component Roomy() { col @theme(apply: comfortable) { Controls() } }
export component Dense() { col @theme(apply: compact) { Controls() } }
"##,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let environment = |scale, high_contrast| {
        SurfaceEnvironment::new(ViewportMetrics::new([800.0, 600.0]), 1.0, 1.0)
            .with_hud_scale(scale)
            .with(|environment| environment.high_contrast = high_contrast)
    };
    let [mut left, mut right] =
        [("Roomy", 1.0, false), ("Dense", 2.0, true)].map(|(entry, scale, high_contrast)| {
            bundle
                .mount(
                    entry,
                    &mut tree,
                    &mut store,
                    BundleMountOptions::default()
                        .with_environment(environment(scale, high_contrast)),
                )
                .unwrap()
        });
    let normal = Color::from_srgb8(32, 32, 32, 255);
    let controls = [&left, &right].map(|mount| {
        tree.children(tree.children(tree.children(mount.root())[0])[0])
            .try_into()
            .unwrap()
    });
    let [[left_default, left_compact], [right_default, right_compact]]: [[NodeId; 2]; 2] = controls;
    let check_surfaces = |tree: &UiTree, left_contrast, right_contrast| {
        for (node, height, high_contrast) in [
            (left_default, 40.0, left_contrast),
            (left_compact, 28.0, left_contrast),
            (right_default, 28.0, right_contrast),
            (right_compact, 28.0, right_contrast),
        ] {
            let style = tree.style(node).unwrap();
            assert_eq!(style.h, Some(AxisSizing::Length(Length::Px(height))));
            assert_eq!(
                style.background,
                if high_contrast { Color::WHITE } else { normal }
            );
        }
        for (node, width) in [(left_default, 10.0), (right_default, 20.0)] {
            assert_eq!(
                tree.style(node).unwrap().w,
                Some(AxisSizing::Length(Length::Px(width)))
            );
        }
    };
    check_surfaces(&tree, false, true);
    left.set_surface_environment(environment(1.0, true));
    right.set_surface_environment(environment(2.0, false));
    right.flush(&mut tree, &mut store).unwrap();
    left.flush(&mut tree, &mut store).unwrap();
    check_surfaces(&tree, true, false);
}

#[test]
fn keyed_theme_scopes_survive_reorder_reload_and_removal() {
    let source = r##"@fret(1)
struct Swatch { id: Int, bright: Bool }
extern readonly rows: List<Swatch>
tokens Palette { base: Color = #000000; tone: Color = $Palette.base }
theme light for Palette { base = #ffffff }
export component Main() {
    col &list {
        for item in rows key item.id {
            row &chip(bg: $Palette.tone) @theme(apply: item.bright ? light : Palette)
        }
    }
}
"##;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let rows = store.path("rows");
    let row = |id: i64, bright: bool| UiValue::List([id.into(), bright.into()].into());
    let populate = |store: &mut DataStore, values: Vec<UiValue>| {
        assert!(store.set(rows, UiValue::List(values.into())));
    };
    populate(&mut store, vec![row(1, false), row(2, true)]);
    let extern_paths = &[rows];
    let options = BundleMountOptions::default().with_extern_paths(extern_paths);
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let [first, second]: [_; 2] = tree.children(list).try_into().unwrap();
    assert_eq!(background(&tree, first), Color::BLACK);
    assert_eq!(background(&tree, second), Color::WHITE);

    populate(&mut store, vec![row(2, true), row(1, false)]);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(list), [second, first]);
    let revised =
        FretBundle::compile_single_module(&format!("// Leading source text.\n{source}")).unwrap();
    mount
        .reload(&revised, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(mount.named_node("list"), Some(list));
    assert_eq!(tree.children(list), [second, first]);
    assert_eq!(background(&tree, first), Color::BLACK);
    assert_eq!(background(&tree, second), Color::WHITE);

    populate(&mut store, vec![row(2, false)]);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(list), [second]);
    assert!(tree.kind(first).is_none());
    assert_eq!(background(&tree, second), Color::BLACK);
    populate(&mut store, vec![row(2, false), row(3, true)]);
    mount.flush(&mut tree, &mut store).unwrap();
    let [survivor, added]: [_; 2] = tree.children(list).try_into().unwrap();
    assert_eq!(survivor, second);
    assert_eq!(background(&tree, survivor), Color::BLACK);
    assert_eq!(background(&tree, added), Color::WHITE);
}

#[test]
fn removing_a_lexical_theme_reveals_the_parent_theme_on_reload() {
    let source = r##"@fret(1)
tokens Palette { accent: Color = #ffffff }
theme parent for Palette { accent = #0000ff }
theme local for Palette extends parent { accent = #000000 }
export component Main() {
    col @theme(apply: parent) { row &swatch(bg: $Palette.accent) @theme(apply: local) }
}
"##;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let options = BundleMountOptions::default();
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let swatch = mount.named_node("swatch").unwrap();
    assert_eq!(background(&tree, swatch), Color::BLACK);

    let cyclic = source.replace("accent = #000000", "accent = $Palette.accent");
    let error = FretBundle::compile_single_module(&cyclic).unwrap_err();
    assert!(error.to_string().contains("cycl"), "{error:?}");
    assert_eq!(background(&tree, swatch), Color::BLACK);

    let revised =
        FretBundle::compile_single_module(&source.replace(" @theme(apply: local)", "")).unwrap();
    mount
        .reload(&revised, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(mount.named_node("swatch"), Some(swatch));
    assert_eq!(background(&tree, swatch), BLUE);
}

#[test]
fn sparse_root_patch_is_atomic_and_only_relayouts_geometry_readers() {
    use fret_data::HostThemePatch;
    let source = r##"@fret(1)
tokens Palette { accent: Color = #000000; span: Length = 12px; font: Length = 14px; ratio: Number = 1.0; enabled: Bool = false; alias: Color = #ffffff }
theme base for Palette { accent = #ff0000 }
theme panel for Palette { accent = #00ff00 }
export component Main() {
    col {
        frame &global(bg: $Palette.accent, w: $Palette.span, h: 10px, opacity: $Palette.ratio)
        text &label("Theme", font_size: $Palette.font)
        frame &local(bg: $Palette.accent) @theme(apply: panel)
        frame &patched(bg: $Palette.accent) @theme(patch: {$Palette.accent: #ffffff})
        frame &alias(bg: $Palette.alias) @theme(patch: {$Palette.alias: $Palette.accent})
        frame &flag(bg: $Palette.enabled ? #ffffff : #000000)
    }
}
"##;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let module = fret_data::parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap();
    let mut mount = module
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let [global, local, patched, flag] =
        ["global", "local", "patched", "flag"].map(|key| mount.named_node(key).unwrap());
    mount
        .set_themes(&mut tree, &mut store, ["base".into()])
        .unwrap();
    let pass = || LayoutPass::new(ViewportMetrics::new([400., 300.]));
    tree.layout(pass());
    let paint = HostThemePatch::new()
        .with_color("$Palette.accent", RED)
        .with_color("Palette.accent", BLUE);
    assert_eq!(paint.len(), 1);
    mount
        .set_theme_patch(&mut tree, &mut store, paint.clone())
        .unwrap();
    assert_eq!(
        [global, local, patched].map(|id| background(&tree, id)),
        [BLUE, GREEN, Color::WHITE]
    );
    assert!(!tree.needs_layout(&pass()));
    let alias = mount.named_node("alias").unwrap();
    assert_eq!(background(&tree, alias), BLUE);
    assert_eq!(
        fret_data::ReadScopedPath::<UiValue>::token("Palette.alias", None)
            .get_at(&store, &mount, alias),
        Some(&UiValue::Color(BLUE))
    );
    assert_eq!(
        fret_data::ReadScopedPath::<UiValue>::token("Palette.accent", None).get(&store, &mount),
        Some(&UiValue::Color(BLUE))
    );
    for key in [
        "Palette.unknown",
        "$view.hud_scale",
        "$env.prefers_high_contrast",
        "Palette.span",
    ] {
        let invalid = HostThemePatch::default()
            .with_color("Palette.accent", GREEN)
            .with_bool(key, true);
        assert!(
            mount
                .set_theme_patch(&mut tree, &mut store, invalid)
                .is_err()
        );
        assert_eq!(background(&tree, global), BLUE);
        assert!(!tree.needs_layout(&pass()));
    }
    let wider = paint
        .with_length("Palette.span", Length::Px(30.))
        .with_number("Palette.ratio", 0.5)
        .with_bool("Palette.enabled", true);
    mount
        .set_theme_patch(&mut tree, &mut store, wider.clone())
        .unwrap();
    assert!(tree.needs_layout(&pass()));
    tree.layout(pass());
    assert_eq!(
        tree.style(global).unwrap().w,
        Some(AxisSizing::Length(Length::Px(30.)))
    );
    assert_eq!(tree.style(global).unwrap().opacity, 0.5);
    assert_eq!(background(&tree, flag), Color::WHITE);
    mount
        .set_theme_patch(
            &mut tree,
            &mut store,
            wider.with_length("Palette.font", Length::Px(24.)),
        )
        .unwrap();
    assert!(tree.needs_layout(&pass()));
    mount.clear_theme_patch(&mut tree, &mut store).unwrap();
    assert_eq!(background(&tree, global), RED);
    assert_eq!(
        tree.style(global).unwrap().w,
        Some(AxisSizing::Length(Length::Px(12.)))
    );
}

#[test]
fn reload_relocates_qualified_host_keys_and_forgets_removed_or_retyped_slots() {
    let source = r##"@fret(1)
tokens Palette { first: Color = #000000; keep: Color = #000000; last: Color = #000000; caption: String = "default" }
export component Main() { frame &box_node(bg: $Palette.keep); text &caption($Palette.caption) }
"##;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let patch = fret_data::HostThemePatch::new()
        .with_color("Palette.first", RED)
        .with_color("Palette.keep", BLUE)
        .with_color("Palette.last", GREEN)
        .with_token("Palette.caption", UiValue::from("runtime text"));
    mount.set_theme_patch(&mut tree, &mut store, patch).unwrap();
    let next = source
        .replace("first: Color = #000000; ", "")
        .replace("last: Color = #000000", "last: Bool = false");
    let again = source.replace(
        "frame &box_node",
        "frame &a(bg: $Palette.first); frame &b(bg: $Palette.last); frame &box_node",
    );
    for revised in [next, again] {
        let next = FretBundle::compile_single_module(&revised).unwrap();
        mount
            .reload(&next, "Main", &mut tree, &mut store, Default::default())
            .unwrap();
        assert_eq!(
            tree.text_content(mount.named_node("caption").unwrap())
                .unwrap()
                .as_str(),
            "runtime text"
        );
        assert_eq!(
            background(&tree, mount.named_node("box_node").unwrap()),
            BLUE
        );
    }
    for name in ["a", "b"] {
        assert_eq!(
            background(&tree, mount.named_node(name).unwrap()),
            Color::BLACK
        );
    }
}

#[test]
fn nested_hud_scale_updates_lexical_portals_and_sanitizes_invalid_inputs() {
    let source = r#"@fret(1)
extern readonly factor: Number
export component Main() {
    col &surface(w: 240px, h: 120px) @portal_host(space: .local, clip: .panel, modal: .local) {
        col &scope(w: 10dp, hud_scale: factor) {
            frame &child(w: 10dp, h: 1rem)
            frame &nested(hud_scale: 2.0, w: 10dp, h: 1px * $view.hud_scale)
            frame &popup(w: 10dp, h: 1px * $view.hud_scale)
                @portal(to: &surface) @anchor_to(&opener, placement: .bottom_start, collision: .none)
        }
        frame &opener(w: 10dp, h: 10px)
    }
}
"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let factor = store.path("factor");
    assert!(store.set(factor, UiValue::F64(1.5)));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[factor]),
        )
        .unwrap();
    for (raw, expected) in [(1.5, 1.5), (2., 2.), (0., 1.), (-1., 1.), (f64::NAN, 1.)] {
        let _ = store.set(factor, UiValue::F64(raw));
        mount.flush(&mut tree, &mut store).unwrap();
        for (name, scale) in [
            ("scope", expected),
            ("child", expected),
            ("nested", expected * 2.),
            ("popup", expected),
            ("opener", 1.),
        ] {
            let style = tree.style(mount.named_node(name).unwrap()).unwrap();
            assert_eq!(
                style.w,
                Some(AxisSizing::Length(Length::Px(10. * scale))),
                "{raw} {name}"
            );
            if name == "child" {
                assert_eq!(style.h, Some(AxisSizing::Length(Length::Rem(scale))));
            }
            if matches!(name, "nested" | "popup") {
                assert_eq!(style.h, Some(AxisSizing::Length(Length::Px(scale))));
            }
        }
    }
}

#[test]
fn pooled_rows_inherit_first_of_one_or_two_lexical_patches_above_host_density_and_tokens() {
    for extra in ["", "frame @theme(patch: {$Palette.ink: #00ff00})"] {
        let source = r##"@fret(1)
tokens Palette { ink: Color = #000000; accent: Color = #000000; zoom: Number = 1.0 }
export component Main() {
    col(hud_scale: $Palette.zoom) @theme(patch: {$Palette.ink: #ff0000}) { col &container_node }
    EXTRA
}
component Row() {
    frame &card(bg: $Palette.ink, w: 10dp, h: 1px * $view.hud_scale)
    frame &badge(bg: $Palette.accent)
}
"##
        .replace("EXTRA", extra);
        let module = fret_data::parse_blueprint(&source)
            .unwrap()
            .compile(&[])
            .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = module
            .mount(&mut tree, &mut store, "Main", Default::default())
            .unwrap();
        let container = mount.named_node("container_node").unwrap();
        let mut pool = fret_data::patch::VirtualRowPool::new(module, "Row", 1, [] as [&str; 0]);
        for (zoom, color) in [(1.5, BLUE), (2., GREEN)] {
            let patch = fret_data::HostThemePatch::new()
                .with_color("Palette.ink", BLUE)
                .with_color("Palette.accent", color)
                .with_number("Palette.zoom", zoom);
            mount.set_theme_patch(&mut tree, &mut store, patch).unwrap();
            pool.inherit_themes(&mut tree, &mut store, &mount, container)
                .unwrap();
            pool.reconcile(&mut tree, &mut store, container, [(1, &[][..])])
                .unwrap();
            let row = pool.row_mount(&1).unwrap();
            let card = row.named_node("card").unwrap();
            assert_eq!(background(&tree, card), RED);
            assert_eq!(background(&tree, row.named_node("badge").unwrap()), color);
            assert_eq!(
                tree.style(card).unwrap().w,
                Some(AxisSizing::Length(Length::Px(10. * zoom as f32)))
            );
            assert_eq!(
                tree.style(card).unwrap().h,
                Some(AxisSizing::Length(Length::Px(zoom as f32)))
            );
        }
    }
}

#[test]
fn hud_scale_reaches_component_arguments_and_event_payloads_in_the_same_flush() {
    use fret_core::{ChangeSource, EventKind, UiAction};
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly zoom: Number
action resize(Length)
component Child(factor: Number) { frame(w: 1px * factor) }
export component Main() {
    col(hud_scale: zoom) {
        col {
            Child &child(factor: $view.hud_scale)
            button &trigger { on click => emit resize(10dp) }
        }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let zoom = store.path("zoom");
    assert!(store.set(zoom, UiValue::F64(1.5)));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[zoom])
                .with_actions(&["resize"]),
        )
        .unwrap();
    for scale in [1.5, 2.0] {
        let _ = store.set(zoom, UiValue::F64(scale));
        mount.flush(&mut tree, &mut store).unwrap();
        let child = mount.named_node("child").unwrap();
        assert_eq!(
            tree.style(child).unwrap().w,
            Some(AxisSizing::Length(Length::Px(scale as f32)))
        );
        assert!(tree.trigger(
            mount.named_node("trigger").unwrap(),
            &EventKind::Click,
            ChangeSource::Programmatic
        ));
        let actions: Vec<_> = store
            .publish_frame(&mut tree, [&mut mount])
            .unwrap()
            .into_actions()
            .collect();
        assert!(
            matches!(actions.as_slice(), [UiAction::Trigger {payload: Some(UiValue::Length(Length::Px(value))), ..}] if *value == scale as f32 * 10.),
            "{actions:?}"
        );
    }
}

#[test]
fn host_patch_numeric_domains_are_atomic() {
    use fret_data::HostThemePatch;
    let module = fret_data::parse_blueprint(
        r#"@fret(1)
tokens Palette {
    ratio: Ratio = 0.5
    scale: RatioScale = 1.0x
    time: Duration = 100ms
    count: Int = 1
    label: String = "default"
    width: Length = 1px
}
export component Main() { frame &panel(w: $Palette.width, hud_scale: 2.0) }
"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = module
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let valid = HostThemePatch::new()
        .with_number("Palette.ratio", 1.0)
        .with_number("Palette.scale", 0.5)
        .with_number("Palette.time", 0.0)
        .with_int("Palette.count", 7)
        .with_str("Palette.label", "active")
        .with_dp("Palette.width", 10.0);
    mount
        .set_theme_patch(&mut tree, &mut store, valid.clone())
        .unwrap();
    for (key, value) in [
        ("Palette.count", UiValue::I64(7)),
        ("Palette.label", UiValue::from("active")),
    ] {
        assert_eq!(
            fret_data::ReadScopedPath::<UiValue>::token(key, None).get(&store, &mount),
            Some(&value)
        );
    }
    for (key, bad) in [
        ("Palette.ratio", -0.1),
        ("Palette.ratio", 1.01),
        ("Palette.scale", 0.0),
        ("Palette.scale", -1.0),
        ("Palette.time", -1.0),
        ("Palette.time", f64::INFINITY),
    ] {
        let invalid = valid
            .clone()
            .with_dp("Palette.width", 20.0)
            .with_number(key, bad);
        assert!(
            mount
                .set_theme_patch(&mut tree, &mut store, invalid)
                .is_err(),
            "{key} {bad}"
        );
        assert_eq!(
            tree.style(mount.named_node("panel").unwrap()).unwrap().w,
            Some(AxisSizing::Length(Length::Px(20.0)))
        );
    }
}

#[test]
fn hud_scale_guards_and_structural_branches_use_the_current_parent() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly zoom: Number
export component Main() {
    col(hud_scale: zoom) {
        col {
            if $view.hud_scale > 1.5 { frame &large(w: 10px) }
            col(hud_scale: 2.0) {
                if 1dp > 3px { frame &scaled(w: 10px) }
            }
            frame &guarded(w: 10dp) { when $view.hud_scale > 1.0 { hud_scale: 0.5 } }
        }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let zoom = store.path("zoom");
    assert!(store.set(zoom, UiValue::F64(1.0)));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[zoom]),
        )
        .unwrap();
    assert!(mount.named_node("large").is_none());
    for (scale, width) in [(2.0, 10.0), (1.8, 9.0), (1.0, 10.0)] {
        assert!(store.set(zoom, UiValue::F64(scale)));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.named_node("large").is_some(), scale > 1.5);
        assert_eq!(mount.named_node("scaled").is_some(), scale > 1.5);
        assert_eq!(
            tree.style(mount.named_node("guarded").unwrap()).unwrap().w,
            Some(AxisSizing::Length(Length::Px(width)))
        );
    }
}

#[test]
fn entering_keyed_rows_keep_their_hud_scale_for_events() {
    use fret_core::{ChangeSource, EventKind, UiAction};
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly scales: List<Int>
action emit_len(Length)
export component Main() {
    col &list {
        for s in scales key s {
            col(hud_scale: s) { button { on click => emit emit_len(10dp) } }
        }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let scales = store.path("scales");
    assert!(store.set(scales, UiValue::List([UiValue::I64(1)].into())));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[scales])
                .with_actions(&["emit_len"]),
        )
        .unwrap();
    assert!(store.set(
        scales,
        UiValue::List([UiValue::I64(1), UiValue::I64(3)].into())
    ));
    mount.flush(&mut tree, &mut store).unwrap();
    let row = tree.children(mount.named_node("list").unwrap())[1];
    let button = tree.children(row)[0];
    assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Programmatic));
    let actions: Vec<_> = store
        .publish_frame(&mut tree, [&mut mount])
        .unwrap()
        .into_actions()
        .collect();
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Trigger {
                payload: Some(UiValue::Length(Length::Px(30.0))),
                ..
            }]
        ),
        "{actions:?}"
    );
}

#[test]
fn hud_scale_guard_does_not_read_its_own_previous_result() {
    let source = r#"@fret(1)
extern readonly tick: Number
export component Main() {
    col(hud_scale: 2.0) {
        frame &child(w: 10dp, h: 1px * tick) {
            when $view.hud_scale > 1.0 { hud_scale: 0.5 }
        }
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let tick = store.path("tick");
    assert!(store.set(tick, UiValue::F64(1.0)));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[tick]),
        )
        .unwrap();
    let child = mount.named_node("child").unwrap();
    for height in [2.0, 3.0, 4.0] {
        assert!(store.set(tick, UiValue::F64(height)));
        mount.flush(&mut tree, &mut store).unwrap();
        let style = tree.style(child).unwrap();
        assert_eq!(style.h, Some(AxisSizing::Length(Length::Px(height as f32))));
        assert_eq!(style.w, Some(AxisSizing::Length(Length::Px(10.0))));
    }
}

#[test]
fn sandbox_scrim_blur_enforces_static_bounds_and_radius_limit() {
    use fret_data::{
        GpuAdmissionResource, GpuSurfaceBounds, MountId, SandboxPolicy, SandboxTags,
        ValidationKind, patch::CustomTagSpec, runtime::BundleError,
    };
    use std::num::NonZeroU32;

    let make_policy = |max_blur_radius| {
        let mut policy = SandboxPolicy::for_mount(MountId("mod.scrim".into()));
        policy.gpu_surface = Some(GpuSurfaceBounds {
            attachment_extent: [512, 512],
            max_scale: 2.0,
            max_samples_per_pixel: NonZeroU32::MIN,
        });
        policy.limits.gpu.max_blur_radius = max_blur_radius;
        policy.limits.gpu.max_backdrop_blurs = 2;
        policy
    };
    let mount_with = |source: &str, max_blur_radius: u32| {
        let bundle = FretBundle::compile_single_module(source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let namespace = MountId("mod.scrim".into());
        let policy = make_policy(max_blur_radius);
        let tags = [CustomTagSpec::new("dialog", &[]).with_sandbox_tag(SandboxTags::BOX)];
        let opts = BundleMountOptions::default()
            .with_tags(&tags)
            .with(|options| {
                options.sandbox = Some(&policy);
                options.namespace = Some(&namespace);
            });
        bundle.mount("Main", &mut tree, &mut store, opts)
    };

    // Unproved dp scrim_blur must fail closed even under a generous blur radius limit.
    let err = mount_with(
        r#"@fret(1)
export component Main() {
    col(hud_scale: 2.0) {
        dialog(open: true, scrim_blur: 16dp) {
            frame(w: 10px, h: 10px) @wire(headless::Dialog::Content)
        }
    }
}"#,
        512,
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            BundleError::Sandbox(ref issue) if issue.kind == ValidationKind::GpuBoundsUnproved
        ),
        "{err:?}"
    );

    // Proved conditional px scrim_blur (upper bound 12px * 2.0 scale = 24px) is admitted at 24
    // and rejected with BlurRadius limit at 23.
    let conditional = r#"@fret(1)
export component Main() {
    state heavy: Bool = true
    dialog(open: true, scrim_blur: heavy ? 12px : 4px) {
        frame(w: 10px, h: 10px) @wire(headless::Dialog::Content)
    }
}"#;
    assert!(mount_with(conditional, 24).is_ok());
    let limit_err = mount_with(conditional, 23).unwrap_err();
    assert!(
        matches!(
            limit_err,
            BundleError::Sandbox(ref issue)
                if issue.kind == ValidationKind::GpuLimit(GpuAdmissionResource::BlurRadius)
        ),
        "{limit_err:?}"
    );
}
