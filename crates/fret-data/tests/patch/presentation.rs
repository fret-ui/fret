use fret_core::{DirtyFlags, InputEvent, PseudoState, UiTree, layout::Direction};
use fret_data::{
    DataStore, UiValue,
    blueprint::parse_blueprint,
    i18n::{L10nRequest, Localizer},
    patch::{mount_blueprint, patch_blueprint},
};
use fret_render::Color;

struct PromptLocalizer;

impl Localizer for PromptLocalizer {
    fn revision(&self) -> u64 {
        0
    }
    fn locale(&self) -> &str {
        "en"
    }
    fn direction(&self) -> Direction {
        Direction::Ltr
    }
    fn format(&self, _: &L10nRequest<'_>, _: &mut String) -> bool {
        false
    }
    fn input_prompt(
        &self,
        action: &str,
        family: &str,
        _: bool,
    ) -> Option<fret_data::i18n::InputPrompt> {
        assert_eq!(action, "accept");
        Some(fret_data::i18n::InputPrompt {
            width: 16.0,
            height: 16.0,
            alt: family.into(),
        })
    }
}

fn localized_bundle(source: &str, english: &str, arabic: &str) -> fret_data::runtime::FretBundle {
    use fret_compiler::{CompileOptions, MemoryPackageFs};
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        r#"
[package]
name = "localized"
version = "1.0.0"
role = "app"
entry = "main.fret"
[i18n]
canonical = "locales/en.ftl"
locales = ["ar"]
"#,
    );
    fs.insert_text("main.fret", source);
    fs.insert_text("locales/en.ftl", english);
    fs.insert_text("locales/ar.ftl", arabic);
    fret_data::runtime::FretBundle::compile_package(&fs, "", None, &CompileOptions::default())
        .unwrap()
}

#[test]
fn logical_padding_mirrors_in_rtl() {
    use fret_core::layout::{LayoutPass, ViewportMetrics};

    let source = parse_blueprint(
        r#"@fret(1)
export component Main() {
    col(w: 100px, h: 40px, pad_end: 4px, pad_start: 20px) {
        frame(w: 1fr, h: 10px)
    }
}
"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = mount_blueprint(&mut tree, &mut store, source, "Main", None).unwrap();
    let parent = tree.children(mount.root())[0];
    let child = tree.children(parent)[0];
    let viewport = ViewportMetrics::new([100.0, 40.0]);
    tree.layout(LayoutPass::new(viewport));
    assert_eq!(
        tree.bounds(child).unwrap().x - tree.bounds(parent).unwrap().x,
        20.0
    );
    tree.set_root_language(Direction::Rtl, None);
    tree.layout(LayoutPass::new(viewport));
    assert_eq!(
        tree.bounds(child).unwrap().x - tree.bounds(parent).unwrap().x,
        4.0
    );
    assert_eq!(tree.content_bounds(parent).unwrap().width, 76.0);
}

#[test]
fn presentation_seat_changes_only_its_mount_projection() {
    use fret_core::{ActiveInputDevice, SeatId};
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    store.set_localizer(Some(Box::new(PromptLocalizer)));
    let source = r#"@fret(1)
action accept()
export component Main() { rich_text(input_prompt(accept)) }
"#;
    let mut first = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let mut second = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let _ = tree.dispatch(
        first.root(),
        InputEvent::Confirm {
            seat: SeatId::PRIMARY,
            device: ActiveInputDevice::Keyboard,
        },
        Default::default(),
    );
    let _ = tree.dispatch(
        second.root(),
        InputEvent::Confirm {
            seat: SeatId(1),
            device: ActiveInputDevice::Gamepad,
        },
        Default::default(),
    );
    tree.set_controller_glyph_family_for_seat(
        SeatId(1),
        fret_core::behaviors::ControllerGlyphFamily::Xbox,
    );
    second
        .set_presentation_seat(&tree, &mut store, SeatId(1))
        .unwrap();
    first.flush(&mut tree, &mut store).unwrap();
    second.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.semantic_node(tree.children(first.root())[0])
            .unwrap()
            .label
            .as_deref(),
        Some("kbm")
    );
    assert_eq!(
        tree.semantic_node(tree.children(second.root())[0])
            .unwrap()
            .label
            .as_deref(),
        Some("xbox")
    );
    assert!(store.find_path("ui.input.device").is_none());
    tree.set_reduced_motion(true);
    assert_eq!(
        first
            .flush(&mut tree, &mut store)
            .unwrap()
            .bindings_evaluated,
        0
    );
    assert_eq!(
        second
            .flush(&mut tree, &mut store)
            .unwrap()
            .bindings_evaluated,
        0
    );
}

#[test]
fn localization_catalog_accepts_public_arguments_and_rejects_secret_arguments() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let label = store.path("host.label");
    let source = r#"@fret(1)
extern readonly label: String = "host.label"
export component Main() { text(f"[{t("title", args: {label: label})}]") }
"#;
    let mut fs = fret_compiler::MemoryPackageFs::new();
    fs.insert_text("fret.toml", "[package]\nname = 'localized'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[i18n]\ncanonical = 'locales/en.ftl'\n");
    fs.insert_text("locales/en.ftl", "title = { $label }\n");
    fs.insert_text(
        "main.fret",
        source.replace("label: String", "secret label: String"),
    );
    let rejected = fret_compiler::compile_package(&fs, "", None, &Default::default());
    assert!(rejected.fretb.is_none());
    assert!(
        rejected
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "E501")
    );

    let at_limit = "é".repeat(24);
    assert!(store.set(label, UiValue::Str(at_limit.clone().into())));
    let bundle = localized_bundle(source, "title = { $label }\n", "title = { $label }\n");
    let mounted = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            fret_data::runtime::BundleMountOptions {
                extern_paths: &[label],
                ..Default::default()
            },
        )
        .unwrap();
    let id = tree.children(mounted.root())[0];
    assert_eq!(
        tree.text_content(id).unwrap().as_str(),
        format!("[{at_limit}]")
    );
}

#[test]
fn mount_reload_and_pseudo_refresh_preserve_localization_and_scope_dirtiness() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let source = |key: &str| {
        localized_bundle(
            &format!(
                r#"@fret(1)
skin Cue {{ when .hover {{ opacity: 0.5 }} }}
export component Main() {{ text &title(f"[{{t("{key}")}}]", skin: Cue) }}
"#
            ),
            "first = first\nsecond = second\n",
            "first = one\nsecond = two\n",
        )
    };
    let mut mounted = source("first")
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let id = mounted.named_node("title").unwrap();
    assert_eq!(tree.text_content(id).unwrap().as_str(), "[first]");
    mounted
        .reload(
            &source("second"),
            "Main",
            &mut tree,
            &mut store,
            Default::default(),
        )
        .unwrap();
    assert_eq!(mounted.named_node("title"), Some(id));
    assert_eq!(tree.text_content(id).unwrap().as_str(), "[second]");
    tree.set_pseudo_state(id, PseudoState::HOVERED, true);
    tree.clear_dirty();
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(id).unwrap().opacity, 0.5);
    assert_eq!(tree.text_content(id).unwrap().as_str(), "[second]");
    assert_eq!(tree.dirty_nodes(), &[id]);
    assert_eq!(tree.dirty_flags(id), DirtyFlags::PAINT);
}

#[test]
fn theme_changes_keep_explicit_overrides_and_live_nodes() {
    let source = r#"@fret(1)
extern readonly dark_mode: Bool
extern readonly override_accent: Bool
tokens Palette { surface: Color = #111111; accent: Color = #000000 }
theme night for Palette { surface = #222222; accent = #ff0000 }
theme day for Palette { surface = #eeeeee; accent = #0000ff }
theme custom for Palette { accent = #00ff00 }
export component Main() {
    col &scope @theme(apply: dark_mode ? night : day) {
        frame &surface(bg: $Palette.surface)
        frame &accent(bg: override_accent ? #00ff00 : $Palette.accent)
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let scheme = store.key::<bool>("dark_mode");
    let explicit = store.key::<bool>("override_accent");
    assert!(store.set_typed(scheme, true));
    assert!(store.set_typed(explicit, false));
    let mut mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let [surface, accent] = ["surface", "accent"].map(|name| mount.named_node(name).unwrap());
    let background = |tree: &UiTree, node| tree.style(node).unwrap().background;
    let gray = |channel| Color::from_srgb8(channel, channel, channel, 255);
    assert_eq!(background(&tree, surface), gray(0x22));
    assert_eq!(background(&tree, accent), Color::from_srgb8(255, 0, 0, 255));
    assert!(store.set_typed(explicit, true));
    assert!(store.set_typed(scheme, false));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(background(&tree, surface), gray(0xee));
    assert_eq!(background(&tree, accent), Color::from_srgb8(0, 255, 0, 255));

    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mount,
        parse_blueprint(&source.replace("dark_mode ? night : day", "dark_mode ? night : Palette"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(mount.named_node("surface"), Some(surface));
    assert_eq!(mount.named_node("accent"), Some(accent));
    assert_eq!(background(&tree, surface), gray(0x11));
    assert_eq!(background(&tree, accent), Color::from_srgb8(0, 255, 0, 255));
    assert!(store.set_typed(explicit, false));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(background(&tree, accent), Color::BLACK);
}

#[test]
fn themes_locale_and_transitions_update_their_own_projections() {
    let source = r#"@fret(1)
extern readonly contrasted: Bool
tokens Palette { accent: Color = #ff0000 }
theme dark for Palette { accent = #001122 }
theme contrast for Palette { accent = #ffffff }
skin Active {
    bg: $Palette.accent
    when .hover { bg: #00ff00; @transition(prop: .bg, duration: 180ms, curve: .ease_out) }
}
export component Main() {
    frame &active(skin: Active) @theme(apply: contrasted ? contrast : Palette)
    frame &scoped(bg: $Palette.accent) @theme(apply: dark)
    frame &overridden(skin: Active, bg: #0000ff)
    text &title(t("title"))
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let contrast = store.key::<bool>("contrasted");
    assert!(store.set_typed(contrast, false));
    let bundle = localized_bundle(source, "title = Fallback\n", "title = عنوان\n");
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            fret_data::runtime::BundleMountOptions {
                extern_paths: &[contrast.id()],
                ..Default::default()
            },
        )
        .unwrap();
    let [active, scoped, inline, title] =
        ["active", "scoped", "overridden", "title"].map(|name| mount.named_node(name).unwrap());
    assert_eq!(tree.text_content(title).unwrap().as_str(), "Fallback");
    let scoped_color = Color::from_srgb8(0x00, 0x11, 0x22, 255);
    let inline_color = Color::from_srgb8(0, 0, 255, 255);
    let hover_color = Color::from_srgb8(0, 255, 0, 255);
    assert_eq!(tree.style(scoped).unwrap().background, scoped_color);
    assert_eq!(tree.style(inline).unwrap().background, inline_color);
    tree.clear_dirty();
    assert!(store.set_typed(contrast, true));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(active).unwrap().background, Color::WHITE);
    assert_eq!(tree.style(scoped).unwrap().background, scoped_color);
    assert!(tree.dirty_nodes().contains(&active));
    assert!(!tree.dirty_nodes().contains(&scoped));
    for id in [active, inline] {
        tree.set_pseudo_state(id, PseudoState::HOVERED, true);
    }
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(active).unwrap().background, Color::WHITE);
    assert_eq!(tree.style(inline).unwrap().background, inline_color);
    let _ = tree.tick_animations(0.181);
    assert_eq!(tree.style(active).unwrap().background, hover_color);
    assert_eq!(tree.style(inline).unwrap().background, hover_color);
    tree.set_pseudo_state(inline, PseudoState::HOVERED, false);
    mount.flush(&mut tree, &mut store).unwrap();
    let _ = tree.tick_animations(0.362);
    assert_eq!(tree.style(inline).unwrap().background, inline_color);
    store.set_system_locale(Some("ar"), Direction::Rtl);
    store.flush(&mut tree);
    tree.clear_dirty();
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        (tree.root_direction(), tree.root_locale()),
        (Direction::Rtl, Some("ar"))
    );
    assert!(tree.dirty_nodes().contains(&title));
    assert!(!tree.dirty_nodes().contains(&scoped));
    assert_eq!(tree.text_content(title).unwrap().as_str(), "عنوان");
}

#[test]
fn input_and_motion_tokens_stay_scoped_across_shared_trees() {
    use fret_core::ActiveInputDevice::{Gamepad, Keyboard};
    let mut store = DataStore::new();
    let source = r#"@fret(1)
export component Main() {
    text_input &editor(value: "width")
    text &motion(f"{$env.prefers_reduced_motion}")
}
"#;
    let mount = |store: &mut DataStore, tree: &mut UiTree| {
        mount_blueprint(tree, store, parse_blueprint(source).unwrap(), "Main", None).unwrap()
    };
    let mut hud = UiTree::new();
    let mut hud_mount = mount(&mut store, &mut hud);
    let root = hud_mount.root();
    let input = hud.children(root)[0];
    let _ = hud.dispatch(
        root,
        InputEvent::Confirm {
            seat: fret_core::SeatId::PRIMARY,
            device: Keyboard,
        },
        Default::default(),
    );
    hud_mount.flush(&mut hud, &mut store).unwrap();

    let mut world = UiTree::new();
    let mut world_mount = mount(&mut store, &mut world);
    world.set_reduced_motion(true);
    let _ = world.dispatch(
        world_mount.root(),
        InputEvent::Confirm {
            seat: fret_core::SeatId::PRIMARY,
            device: Gamepad,
        },
        Default::default(),
    );
    world_mount.flush(&mut world, &mut store).unwrap();
    let mut idle = UiTree::new();
    let _idle_mount = mount(&mut store, &mut idle);
    hud_mount.flush(&mut hud, &mut store).unwrap();
    assert_eq!(hud.children(root).len(), 2);
    assert_eq!(
        hud.text_content(hud.children(root)[1]).unwrap().as_str(),
        "false"
    );

    hud.set_focus(Some(input));
    let _ = hud.dispatch(
        root,
        InputEvent::ImePreedit {
            text: "中文".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    for _ in 0..3 {
        world_mount.flush(&mut world, &mut store).unwrap();
        hud_mount.flush(&mut hud, &mut store).unwrap();
        assert_eq!(hud.focused(), Some(input));
        assert_eq!(
            hud.marked_range_utf16(input),
            Some(fret_core::Utf16Range::new(5, 7))
        );
        assert_eq!(hud.children(root).len(), 2);
    }
}
