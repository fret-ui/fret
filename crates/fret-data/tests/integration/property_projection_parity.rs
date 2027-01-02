//! Compiler schema parity and behavioral projection through verified v1 bundles.

#![cfg(feature = "source")]

#[path = "property_projection_parity/builtin_props.rs"]
mod builtin_props;

use fret_core::text::RevealLimit;
use std::{collections::BTreeSet, fmt::Write};

use fret_compiler::{
    CompileOptions, CompileOutput, MemoryPackageFs, Severity, compile_package,
    contract::{
        BUILTIN_PROPERTY_KEYWORDS, COMMON_PROPERTIES, CONTROLLER_KEYWORDS, ELEMENT_PROPERTIES,
    },
};
use fret_core::{
    ChangeSource, CursorIcon, EventKind, NodeId, NodeKind, NodeStyle, PseudoState, UiAction,
    UiTree,
    input::TouchAction,
    layout::{
        AlignItems, AxisSizing, Direction, DisplayMode, LayoutPass, Length, Overflow,
        ViewportMetrics,
    },
    paint::{PaintCache, extract_draw_list},
    semantics::SemanticsRole,
    text::{EnterKeyHint, FontStyle, FontWeight, InputMode, TextLayoutCache, VisibleCharsMode},
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue,
    i18n::{InputPrompt, L10nRequest, Localizer},
    runtime::{BundleMountOptions, FretBundle, ModArchive, MountedBundle},
};
use fret_loader::{
    MountProfile, SafeBytes, SectionKind, blake3_64,
    schema::{AnchorKeyword, AnimProp, BuiltinProp},
};
use fret_render::{
    BlendMode, BorderStyle, Color, DrawCmd, DrawList, TextureFit, TextureId, TextureSampling,
};

#[test]
fn compiler_property_domains_cover_the_schema() {
    // Text-editor paint keys are the schema's extra style-block properties.
    let common: BTreeSet<_> = COMMON_PROPERTIES.iter().copied().collect();
    let elements: BTreeSet<_> = ELEMENT_PROPERTIES
        .iter()
        .flat_map(|(_, props)| props.iter().copied())
        .collect();
    let style = BuiltinProp::STYLE_EXTRA_NAMES;
    let compiler: BTreeSet<_> = common
        .iter()
        .chain(&elements)
        .copied()
        .chain(style.iter().copied())
        .collect();
    let schema: BTreeSet<_> = BuiltinProp::ALL.iter().map(|prop| prop.as_str()).collect();
    assert_eq!(schema.len(), BuiltinProp::ALL.len());
    assert_eq!(compiler, schema);
    assert_eq!(
        common,
        schema
            .iter()
            .copied()
            .filter(|name| BuiltinProp::from_name(name).unwrap().is_common())
            .collect()
    );
    assert_eq!(
        elements
            .difference(&common)
            .copied()
            .collect::<BTreeSet<_>>(),
        BuiltinProp::ELEMENT_ONLY_NAMES.iter().copied().collect()
    );

    let colors = ["#369", "#a6e", "#fd2"];
    assert_eq!(style.len(), colors.len());
    let mut source = String::from("@fret(1)\nskin EditorInk {\n");
    for (property, ink) in style.iter().zip(colors) {
        writeln!(source, "    {property}: {ink}").unwrap();
    }
    source.push_str("}\nexport component Main() { text_input &editor(skin: EditorInk) }\n");
    let mut scene = Scene::new(
        &app(&source),
        DataStore::new(),
        BundleMountOptions::default(),
    );
    scene.flush();
    let ink = scene.tree.text_style(scene.node("editor")).unwrap();
    assert_eq!(
        [ink.caret_color, ink.selection_color, ink.placeholder_color],
        colors.map(|ink| Some(color(ink)))
    );
}

#[test]
fn core_authored_enum_tables_match_compiler_closed_keyword_domains() {
    let keywords = |name: &str| -> BTreeSet<&str> {
        BUILTIN_PROPERTY_KEYWORDS
            .iter()
            .find_map(|&(prop, cases)| (prop == name).then_some(cases))
            .unwrap_or_else(|| panic!("missing BUILTIN_PROPERTY_KEYWORDS entry for `{name}`"))
            .iter()
            .copied()
            .collect()
    };

    for (prop, core_names) in [
        ("role", SemanticsRole::AUTHORED_NAMES),
        ("a11y_role", SemanticsRole::AUTHORED_NAMES),
        ("cursor", CursorIcon::AUTHORED_NAMES),
        ("input_mode", InputMode::AUTHORED_NAMES),
        ("enter_key_hint", EnterKeyHint::AUTHORED_NAMES),
        ("touch_action", TouchAction::AUTHORED_NAMES),
    ] {
        let allowed = keywords(prop);
        for &authored in core_names {
            let snake = authored.replace('-', "_");
            assert!(
                allowed.contains(snake.as_str()),
                "`fret-core` authored name `{authored}` (snake `{snake}`) is missing from compiler closed keyword table for `{prop}`"
            );
        }
    }
}

#[test]
fn controller_keyword_contract_stays_in_sync_with_runtime_decoder() {
    assert_eq!(
        CONTROLLER_KEYWORDS,
        fret_loader::schema::CONTROLLER_KEYWORDS
    );
    // Protect the expected surface independently of the implementation table.
    let expected_keys: BTreeSet<&str> = [
        "orientation",
        "value_unit",
        "collision",
        "activation",
        "visibility",
        "pattern",
        "selection_fallback",
        "keep_lifecycle",
        "indicator_space",
        "cue_haptic",
        "side",
        "align",
        "placement",
        "swipe_direction",
        "selection_mode",
        "collision_detection",
        "displacement",
    ]
    .into_iter()
    .collect();
    let actual_keys: BTreeSet<&str> = CONTROLLER_KEYWORDS.iter().map(|&(k, _)| k).collect();
    assert_eq!(actual_keys, expected_keys);
    assert_eq!(actual_keys.len(), CONTROLLER_KEYWORDS.len());
    for &(prop, cases) in CONTROLLER_KEYWORDS {
        assert!(!cases.is_empty(), "empty keyword list for `{prop}`");
        for &case in cases {
            assert!(
                !case.contains('-'),
                "controller keyword `{prop}` case `{case}` must be snake_case"
            );
        }
    }
}

const APP_MANIFEST: &str =
    "[package]\nname = 'projection'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n";
const IMAGE: &str = "assets/photo.png";
const FONT: &[u8] = include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf");

fn package(source: &str, manifest_suffix: &str) -> MemoryPackageFs {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", format!("{APP_MANIFEST}{manifest_suffix}"));
    fs.insert_text("main.fret", source);
    fs
}

fn compile(fs: &MemoryPackageFs) -> CompileOutput {
    compile_package(fs, "", None, &CompileOptions::default())
}

fn load(output: CompileOutput) -> FretBundle {
    assert!(
        output
            .diagnostics
            .iter()
            .all(|issue| issue.severity != Severity::Error),
        "{:#?}",
        output.diagnostics
    );
    let bytes = output.fretb.expect("compiler must emit an App bundle");
    FretBundle::from_fretb(&bytes, &MountProfile::default()).expect("load ABI v1 bundle")
}

fn app(source: &str) -> FretBundle {
    load(compile(&package(source, "")))
}

fn image_app(source: &str) -> (FretBundle, [([u8; 16], TextureId); 1]) {
    let mut fs = package(source, "[assets]\ninclude = ['assets/photo.png']\n");
    fs.insert_bytes(IMAGE, image_header());
    let bundle = load(compile(&fs));
    let textures = [(bundle.asset(0).unwrap().digest(), TextureId(7))];
    (bundle, textures)
}

fn image_header() -> Vec<u8> {
    // Only the dimensions are needed for ABI verification. The host supplies the texture ID.
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend_from_slice(&32u32.to_be_bytes());
    png.extend_from_slice(&16u32.to_be_bytes());
    png
}

struct Scene {
    tree: UiTree,
    store: DataStore,
    mount: MountedBundle,
}

impl Scene {
    fn new(bundle: &FretBundle, mut store: DataStore, options: BundleMountOptions<'_>) -> Self {
        let mut tree = UiTree::new();
        let mount = bundle
            .mount("Main", &mut tree, &mut store, options)
            .expect("mount ABI v1 bundle");
        Self { tree, store, mount }
    }

    fn from_source(source: &str) -> Self {
        Self::new(
            &app(source),
            DataStore::new(),
            BundleMountOptions::default(),
        )
    }

    fn node(&self, name: &str) -> NodeId {
        self.mount
            .named_node(name)
            .unwrap_or_else(|| panic!("missing node &{name}"))
    }

    fn style(&self, name: &str) -> NodeStyle {
        self.tree.style(self.node(name)).unwrap()
    }

    fn flush(&mut self) {
        self.mount
            .flush(&mut self.tree, &mut self.store)
            .expect("flush bundle");
    }

    fn layout(&mut self, width: f32, height: f32) {
        self.tree
            .layout(LayoutPass::new(ViewportMetrics::new([width, height])));
    }

    fn draw(&self) -> DrawList {
        let mut list = DrawList::new();
        extract_draw_list(
            &self.tree,
            self.mount.root(),
            &mut TextLayoutCache::new(),
            &mut PaintCache::new(),
            1.0,
            &mut list,
        );
        list
    }
}

fn color(hex: &str) -> Color {
    Color::from_hex(hex).unwrap()
}

fn text_cache() -> TextLayoutCache {
    let mut text = TextLayoutCache::new();
    assert_eq!(text.register_font_bytes(FONT), 1);
    text
}

#[test]
fn border_colors_resolve_physical_and_logical_edges_in_ltr_and_rtl() {
    for (direction, [left, right]) in [("ltr", ["#00f", "#ff0"]), ("rtl", ["#ff0", "#00f"])] {
        let mut scene = Scene::from_source(&format!(
            r##"@fret(1)
export component Main() {{
    frame &card(w: 60px, h: 40px, direction: .{direction}, border_width: 2px,
        border_left_color: #f00, border_right_color: #0f0,
        border_top_color: #f0f, border_bottom_color: #0ff,
        border_start_color: #00f, border_end_color: #ff0)
}}
"##
        ));
        let style = scene.style("card");
        assert_eq!(
            style.border_color_overrides,
            ["#f00", "#0f0", "#f0f", "#0ff"].map(|hex| Some(color(hex))),
            "{direction}"
        );
        assert_eq!(
            style.border_inline_colors,
            ["#00f", "#ff0"].map(|hex| Some(color(hex))),
            "{direction}"
        );
        scene.layout(60.0, 40.0);
        let list = scene.draw();
        let colors: Vec<_> = list
            .commands()
            .iter()
            .filter_map(|command| {
                let DrawCmd::SdfQuad {
                    paint: Some(paint), ..
                } = command
                else {
                    return None;
                };
                list.decoration(list.quad_paint(*paint)?.decoration?)?
                    .border_colors
            })
            .map(|colors| colors.to_array())
            .collect();
        assert_eq!(
            colors,
            [[left, right, "#f0f", "#0ff"].map(color)],
            "{direction}"
        );
    }
}

#[test]
fn text_reveal_modes_and_test_id_reach_retained_nodes() {
    let scene = Scene::from_source(
        r#"@fret(1)
export component Main() {
    col {
        frame &target(test_id: "projection-target")
        text &before_string("hello world", visible_chars: 3, visible_chars_mode: "before_shaping")
        text &after_string("hello world", visible_chars: 3, visible_chars_mode: "after_shaping")
        text &before_dot("hello world", visible_chars: 3, visible_chars_mode: .before_shaping)
        text &after_dot("hello world", visible_chars: 3, visible_chars_mode: .after_shaping)
    }
}
"#,
    );
    for (name, mode) in [
        ("before_string", VisibleCharsMode::BeforeShaping),
        ("after_string", VisibleCharsMode::AfterShaping),
        ("before_dot", VisibleCharsMode::BeforeShaping),
        ("after_dot", VisibleCharsMode::AfterShaping),
    ] {
        let style = scene.tree.text_style(scene.node(name)).unwrap();
        assert_eq!(style.reveal, RevealLimit::Chars(3), "{name}");
        assert_eq!(style.visible_chars_mode, mode, "{name}");
    }
    assert_eq!(
        scene
            .tree
            .authored_semantics(scene.node("target"))
            .unwrap()
            .test_id
            .as_deref(),
        Some("projection-target")
    );
}

#[test]
fn pixel_snap_keywords_and_booleans_reach_retained_style() {
    let scene = Scene::from_source(
        r#"@fret(1)
export component Main() {
    col {
        frame &automatic(pixel_snap: .auto)
        frame &off(pixel_snap: false)
        frame &enabled(pixel_snap: true)
        frame &unsnapped(pixel_snap: .none)
    }
}
"#,
    );
    for (name, snap) in [
        ("automatic", None),
        ("off", Some(false)),
        ("enabled", Some(true)),
        ("unsnapped", Some(false)),
    ] {
        assert_eq!(scene.style(name).pixel_snap, snap, "{name}");
    }
}

#[test]
fn image_and_viewport_resolve_sampling_and_scale_down() {
    let (bundle, textures) = image_app(
        r#"@fret(1)
export component Main() {
    col {
        image &image_near(asset("assets/photo.png"), size: 40px, fit: .scale_down, sampling: .nearest)
        image &image_linear(asset("assets/photo.png"), size: 40px, sampling: .linear)
        viewport &view_near(texture: asset("assets/photo.png"), size: 40px, sampling: .nearest)
        viewport &view_linear(texture: asset("assets/photo.png"), size: 40px, sampling: .linear)
    }
}
"#,
    );
    let scene = Scene::new(
        &bundle,
        DataStore::new(),
        BundleMountOptions::default().with_textures(&textures),
    );
    for (name, sampling) in [
        ("image_near", TextureSampling::Nearest),
        ("image_linear", TextureSampling::Linear),
        ("view_near", TextureSampling::Nearest),
        ("view_linear", TextureSampling::Linear),
    ] {
        assert_eq!(scene.style(name).texture_sampling, sampling, "{name}");
    }
    let image = scene.node("image_near");
    assert!(matches!(
        scene.tree.kind(image),
        Some(NodeKind::Sprite {
            texture: TextureId(7),
            ..
        })
    ));
    assert_eq!(scene.tree.sprite_fit(image), TextureFit::ScaleDown);
}

#[test]
fn anchors_resolve_logical_and_physical_positions() {
    use AlignItems as A;
    use AnchorKeyword as K;

    for (direction, left, right) in [("ltr", A::START, A::END), ("rtl", A::END, A::START)] {
        let mut source = format!(
            "@fret(1)\nexport component Main() {{\n    stack(direction: .{direction}, size: 100px) {{\n"
        );
        for anchor in K::ALL {
            let name = anchor.as_str();
            writeln!(source, "        frame &anchor_{name}(anchor: .{name})").unwrap();
        }
        source.push_str("    }\n}\n");
        let scene = Scene::from_source(&source);
        for &anchor in K::ALL {
            let (horizontal, vertical) = match anchor {
                K::TopStart => (A::START, A::START),
                K::Top | K::TopCenter => (A::CENTER, A::START),
                K::TopEnd => (A::END, A::START),
                K::Start => (A::START, A::CENTER),
                K::Center => (A::CENTER, A::CENTER),
                K::End => (A::END, A::CENTER),
                K::BottomStart => (A::START, A::END),
                K::Bottom | K::BottomCenter => (A::CENTER, A::END),
                K::BottomEnd => (A::END, A::END),
                K::Fill => (A::STRETCH, A::STRETCH),
                K::TopLeft => (left, A::START),
                K::TopRight => (right, A::START),
                K::BottomLeft => (left, A::END),
                K::BottomRight => (right, A::END),
                K::Left => (left, A::CENTER),
                K::Right => (right, A::CENTER),
            };
            let style = scene.style(&format!("anchor_{}", anchor.as_str()));
            assert_eq!(
                (style.justify_self, style.align_self),
                (Some(horizontal), Some(vertical)),
                "{direction} {anchor:?}"
            );
        }
    }
}

#[test]
fn scroll_axis_and_ensure_visible_reveal_a_key_once_per_change() {
    let bundle = app(r#"@fret(1)
extern readonly target: String? = "target"
export component Main() {
    scroll_view &lane(axis: .row, w: 100px, h: 40px, ensure_visible_key: target) {
        frame(key: "first", w: 100px, h: 40px)
        frame(w: 100px, h: 40px)
        frame(item_key: "last", w: 100px, h: 40px)
    }
}
"#);
    let mut store = DataStore::new();
    let target = store.path("target");
    assert!(store.set(target, "last".into()));
    let mut scene = Scene::new(
        &bundle,
        store,
        BundleMountOptions::default().with_extern_paths(&[target]),
    );
    let lane = scene.node("lane");
    assert_eq!(scene.tree.scroll_axes(lane), [true, false]);
    scene.layout(100.0, 40.0);
    scene.flush();
    assert_eq!(scene.tree.scroll_offset(lane), [200.0, 0.0]);
    assert!(scene.tree.set_scroll_offset(lane, [50.0, 0.0]));
    scene.flush();
    assert_eq!(scene.tree.scroll_offset(lane), [50.0, 0.0]);
    assert!(scene.store.set(target, "first".into()));
    scene.flush();
    assert_eq!(scene.tree.scroll_offset(lane), [0.0, 0.0]);
}

#[test]
fn portal_projects_blur_and_wheel_dismissal_independently() {
    let bundle = app(r#"@fret(1)
extern readonly blur: Bool = "blur"
extern readonly wheel: Bool = "wheel"
export component Main() {
    stack &host(size: 100px) @portal_host(space: .local, clip: .panel, modal: .local) {
        frame &overlay(size: 16px, layer: .popover, dismiss_on_blur: blur, dismiss_on_wheel: wheel)
            @portal(to: &host)
    }
}
"#);
    let mut store = DataStore::new();
    let blur = store.path("blur");
    let wheel = store.path("wheel");
    assert!(store.set(blur, false.into()));
    assert!(store.set(wheel, false.into()));
    let mut scene = Scene::new(
        &bundle,
        store,
        BundleMountOptions::default().with_extern_paths(&[blur, wheel]),
    );
    scene.layout(100.0, 100.0);
    let overlay = scene.node("overlay");
    for (want_blur, want_wheel) in [
        (false, false),
        (true, false),
        (false, true),
        (true, true),
        (false, false),
    ] {
        let _ = scene.store.set(blur, want_blur.into());
        let _ = scene.store.set(wheel, want_wheel.into());
        scene.flush();
        let layer = scene
            .tree
            .surface_layers(scene.mount.root())
            .find(|layer| layer.root == overlay)
            .expect("portal layer");
        assert_eq!(
            (layer.dismiss_on_blur, layer.dismiss_on_wheel),
            (want_blur, want_wheel)
        );
    }
}

#[test]
fn builtin_keyword_domains_survive_the_bundle_and_reach_runtime_projection() {
    use fret_core::{
        layout::{JustifyContent, LayoutDirection, OverscrollBehavior, Size},
        semantics::{LiveRegion, Orientation},
        text::{Alignment, ResolvedTextStyle},
    };
    use fret_render::{BackgroundClip, Isolation};

    let representatives = [
        ("display", "none"),
        ("bg_clip", "padding_box"),
        ("border_style", "dashed"),
        ("direction", "rtl"),
        ("overflow", "clip"),
        ("overflow_x", "scroll"),
        ("overflow_y", "auto"),
        ("overscroll", "contain"),
        ("dir", "col"),
        ("wrap", "balance"),
        ("fit_tolerance", "infinite"),
        ("axis", "row"),
        ("align", "end"),
        ("align_x", "center"),
        ("align_y", "baseline"),
        ("distribute", "space_evenly"),
        ("self_align", "center"),
        ("self_align_x", "end"),
        ("self_align_y", "stretch"),
        ("self_cross_align", "baseline"),
        ("anchor", "bottom_end"),
        ("blend_mode", "multiply"),
        ("isolation", "isolate"),
        ("mask", "clip"),
        ("text_align", "justify"),
        ("font_style", "italic"),
        ("font_numeric", "tabular"),
        ("text_decoration", "underline"),
        ("text_decoration_style", "wavy"),
        ("text_render_mode", "pixel_crisp"),
        ("text_box_trim", "cap_alphabetic"),
        ("overflow_wrap", "anywhere"),
        ("typography_boundary", "reset"),
        ("visible_chars_mode", "before_shaping"),
        ("hit", "force"),
        ("focus_mode", "click"),
        ("focusable", "accessibility"),
        ("fit", "scale_down"),
        ("pixel_snap", "none"),
        ("sampling", "nearest"),
        ("nine_slice_x", "tile"),
        ("nine_slice_y", "tile_fit"),
        ("a11y", "decorative"),
        ("role", "button"),
        ("a11y_role", "heading"),
        ("a11y_live", "polite"),
        ("aria_live", "assertive"),
        ("aria_orientation", "vertical"),
        ("aria_sort", "descending"),
        ("aria_current", "page"),
        ("cursor", "pointer"),
        ("ime_purpose", "email"),
        ("input_mode", "numeric"),
        ("enter_key_hint", "search"),
        ("drag_effect", "copy"),
        ("drop_zones", "vertical"),
        ("touch_action", "pan_x"),
        ("layer", "popover"),
        ("safe_area", "title"),
        ("fill_rule", "evenodd"),
        ("stroke_linecap", "round"),
        ("stroke_linejoin", "bevel"),
        ("truncate", "ellipsis"),
    ];
    assert_eq!(
        representatives
            .iter()
            .map(|&(prop, _)| prop)
            .collect::<BTreeSet<_>>(),
        BUILTIN_PROPERTY_KEYWORDS
            .iter()
            .map(|&(prop, _)| prop)
            .collect(),
    );
    let mut source =
        String::from("@fret(1)\nexport component Main() {\n    stack(size: 240px) {\n");
    for &(prop, keyword) in &representatives {
        assert!(
            BUILTIN_PROPERTY_KEYWORDS
                .iter()
                .any(|&(name, cases)| name == prop && cases.contains(&keyword)),
            "{prop}: .{keyword}"
        );
        let (tag, args) = match prop {
            "dir" | "wrap" => ("flow", ""),
            "fit_tolerance" => ("grid_lanes", ""),
            "axis" => ("scroll_view", ""),
            "fit" | "sampling" => ("image", "asset(\"assets/photo.png\"), "),
            "nine_slice_x" | "nine_slice_y" => {
                ("nine_slice", "texture: asset(\"assets/photo.png\"), ")
            }
            "fill_rule" | "stroke_linecap" | "stroke_linejoin" => {
                ("icon", "path: \"M0 0 L8 0 L8 8 Z\", ")
            }
            "safe_area" => ("hud_layer", ""),
            "visible_chars_mode"
            | "truncate"
            | "text_align"
            | "font_style"
            | "font_numeric"
            | "text_decoration"
            | "text_decoration_style"
            | "text_render_mode"
            | "text_box_trim"
            | "overflow_wrap" => ("text", "\"A sample\", "),
            "ime_purpose" | "input_mode" | "enter_key_hint" => ("text_input", ""),
            _ => ("row", ""),
        };
        let size = if tag == "text" {
            "w: .fit, h: .fit"
        } else {
            "size: 40px"
        };
        writeln!(
            source,
            "        {tag} &case_{prop}({args}{size}, {prop}: .{keyword})"
        )
        .unwrap();
    }
    source.push_str("    }\n}\n");
    let (bundle, textures) = image_app(&source);
    let mut scene = Scene::new(
        &bundle,
        DataStore::new(),
        BundleMountOptions::default()
            .with_textures(&textures)
            .with(|options| options.capture_properties = true),
    );
    let mut mismatches = Vec::new();
    for (prop, keyword) in representatives {
        if prop == "display" {
            continue;
        }
        let node = scene.node(&format!("case_{prop}"));
        let value = if prop == "align" {
            keyword.into()
        } else {
            UiValue::U64(blake3_64(keyword.as_bytes()))
        };
        let actual = scene.mount.active_property(&scene.store, node, prop);
        if actual != Some(&value) {
            mismatches.push((prop, keyword, actual, value));
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:?}");
    assert_eq!(scene.style("case_display").display_mode, DisplayMode::None);
    assert_eq!(
        scene.style("case_wrap").flex_wrap,
        fret_core::layout::FlexWrap::Balance
    );
    assert_eq!(
        scene.style("case_fit_tolerance").fit_tolerance,
        fret_core::layout::FitTolerance::Infinite
    );
    assert_eq!(scene.style("case_overflow").overflow_x, Overflow::Clip);
    assert_eq!(scene.style("case_overflow").overflow_y, Overflow::Clip);
    assert_eq!(scene.style("case_overflow_x").overflow_x, Overflow::Scroll);
    assert_eq!(scene.style("case_overflow_y").overflow_y, Overflow::Auto);
    assert_eq!(
        scene.style("case_overscroll").overscroll_behavior,
        OverscrollBehavior::Contain
    );
    assert_eq!(
        scene.style("case_direction").direction,
        LayoutDirection::Rtl
    );
    assert_eq!(
        scene
            .style("case_bg_clip")
            .decoration
            .unwrap()
            .background_clip,
        BackgroundClip::PaddingBox
    );
    assert_eq!(
        scene
            .style("case_border_style")
            .decoration
            .unwrap()
            .border_style,
        BorderStyle::Dashed
    );
    assert_eq!(
        scene.style("case_blend_mode").blend_mode,
        BlendMode::Multiply
    );
    assert_eq!(scene.style("case_isolation").isolation, Isolation::Isolate);
    assert_eq!(scene.style("case_align").align_items, AlignItems::END);
    assert_eq!(
        scene.style("case_align_x").justify_content,
        JustifyContent::CENTER
    );
    assert_eq!(
        scene.style("case_align_y").align_items,
        AlignItems::BASELINE
    );
    assert_eq!(
        scene.style("case_distribute").justify_content,
        JustifyContent::SPACE_EVENLY
    );
    assert_eq!(
        scene.tree.scroll_axes(scene.node("case_axis")),
        [true, false]
    );
    assert_eq!(
        scene.tree.sprite_fit(scene.node("case_fit")),
        TextureFit::ScaleDown
    );
    assert_eq!(
        scene
            .tree
            .resolve_node_text_render_mode(scene.node("case_text_render_mode")),
        fret_render::TextRenderMode::PixelCrisp {
            base_ppem: 0,
            world_aa: false,
        }
    );
    assert_eq!(
        scene
            .tree
            .text_style(scene.node("case_text_box_trim"))
            .unwrap()
            .text_box_trim,
        fret_core::text::TextBoxTrim::CapAlphabetic
    );
    assert_eq!(
        scene.style("case_sampling").texture_sampling,
        TextureSampling::Nearest
    );
    assert_eq!(scene.style("case_cursor").cursor, Some(CursorIcon::Pointer));
    assert_eq!(
        scene.style("case_touch_action").touch_action,
        TouchAction::PanX
    );
    let semantics = |property| scene.tree.authored_semantics(scene.node(property)).unwrap();
    assert_eq!(semantics("case_role").role, SemanticsRole::Button);
    assert_eq!(semantics("case_a11y_role").role, SemanticsRole::Heading);
    assert_eq!(semantics("case_a11y_live").live, Some(LiveRegion::Polite));
    assert_eq!(
        semantics("case_aria_live").live,
        Some(LiveRegion::Assertive)
    );
    assert_eq!(
        semantics("case_aria_orientation").orientation,
        Some(Orientation::Vertical)
    );

    let [slanted, tabular, justified, underlined, wavy] = [
        "case_font_style",
        "case_font_numeric",
        "case_text_align",
        "case_text_decoration",
        "case_text_decoration_style",
    ]
    .map(|name| scene.node(name));
    let mut measured = [false; 5];
    let mut measure = |node, _: &NodeKind, style: ResolvedTextStyle<'_>, _, _| {
        if node == slanted {
            assert_eq!(style.font_style, FontStyle::Italic);
            measured[0] = true;
        } else if node == tabular {
            assert!(style.tabular_nums);
            measured[1] = true;
        } else if node == justified {
            assert_eq!(style.alignment, Alignment::Justify);
            measured[2] = true;
        } else if node == underlined {
            assert_eq!(
                style.decoration.line,
                fret_core::text::TextDecorationLine::UNDERLINE
            );
            measured[3] = true;
        } else if node == wavy {
            assert_eq!(
                style.decoration.style,
                fret_core::text::TextDecorationStyle::Wavy
            );
            measured[4] = true;
        }
        Size {
            width: 48.0,
            height: 16.0,
        }
    };
    scene
        .tree
        .layout(LayoutPass::new(ViewportMetrics::new([240.0, 240.0])).with_measure(&mut measure));
    assert_eq!(measured, [true; 5]);
}

#[test]
fn every_controller_keyword_decodes_to_its_runtime_property_value() {
    let mut source = String::from("@fret(1)\nexport component Main() {\n    col {\n");
    let mut expected = Vec::new();
    for &(prop, cases) in CONTROLLER_KEYWORDS {
        let tag = match prop {
            "orientation" | "collision" => "slider",
            "value_unit" => "split_pane",
            "activation" | "selection_fallback" | "keep_lifecycle" | "indicator_space" => "tabs",
            "visibility" => "scroll_bar",
            "pattern" => "pin_input",
            "cue_haptic" => "button",
            "side" | "align" => "popover",
            "placement" => "menu",
            "swipe_direction" => "toast_viewport",
            "selection_mode" => "tree_view",
            "collision_detection" | "displacement" => "sortable",
            _ => panic!("missing receiver for controller keyword `{prop}`"),
        };
        assert_eq!(
            fret_compiler::contract::property_keywords(
                Some(tag),
                prop,
                fret_compiler::contract::PropertyAuthoringContext::Node
            ),
            Some(cases),
            "{tag}.{prop}"
        );
        for &keyword in cases {
            let handle = format!("case_{}", expected.len());
            let mut endpoints = String::new();
            if let Some(controller) = fret_compiler::hir::wire_table::CONTROLLERS
                .iter()
                .find(|c| c.tag == tag)
            {
                for role in controller.roles {
                    use fret_compiler::hir::wire_table::Cardinality;
                    if matches!(role.cardinality, Cardinality::One | Cardinality::OneOrMore) {
                        writeln!(
                            endpoints,
                            "row @wire(headless::{}::{})",
                            controller.name, role.nominal
                        )
                        .unwrap();
                    }
                }
            }
            writeln!(
                source,
                "        {tag} &{handle}({prop}: .{keyword}) {{ {endpoints} }}"
            )
            .unwrap();
            expected.push((handle, prop, keyword));
        }
    }
    source.push_str("    }\n}\n");
    let scene = Scene::new(
        &app(&source),
        DataStore::new(),
        BundleMountOptions::default().with(|options| options.capture_properties = true),
    );
    for (handle, prop, keyword) in expected {
        assert_eq!(
            scene
                .mount
                .active_property(&scene.store, scene.node(&handle), prop),
            Some(&keyword.into()),
            "{prop}: .{keyword}"
        );
    }
}

#[test]
fn environment_scheme_projects_unit_enum_discriminants_and_null() {
    use fret_data::ColorScheme;
    use fret_loader::schema::{AuthoringSchema, QueryRoot};
    let field = AuthoringSchema::query_field(QueryRoot::Env, "color_scheme").unwrap();
    assert_eq!(field.type_name(), "ColorScheme?");
    let bundle = app(r#"@fret(1)
export component Main() {
    menu &probe(arg: $env.color_scheme) { row @wire(headless::Menu::Content) }
}
"#);
    let mut scene = Scene::new(
        &bundle,
        DataStore::new(),
        BundleMountOptions::default().with(|o| o.capture_properties = true),
    );
    let node = scene.node("probe");
    for (scheme, expected) in [
        (Some(ColorScheme::Dark), UiValue::U64(1)),
        (Some(ColorScheme::Light), UiValue::U64(0)),
        (None, UiValue::Null),
    ] {
        let env = SurfaceEnvironment::new(ViewportMetrics::new([480.0, 240.0]), 1.0, 1.0)
            .with(|e| e.color_scheme = scheme);
        scene
            .store
            .set_surface_environment(&scene.tree, scene.mount.root(), env);
        scene.flush();
        assert_eq!(
            scene.mount.active_property(&scene.store, node, "arg"),
            Some(&expected)
        );
    }
}

#[test]
fn prelude_parameters_project_keywords_and_scaled_controller_lengths() {
    let bundle = app(r#"@fret(1)
component Panel(edge: AnchorSide, alignment: AnchorAlign, pos: Placement, axis: Orientation, space: Length) {
    col {
        popover(key: "panel", side: edge, align: alignment, placement_gap: space) { row @wire(headless::Popover::Content) }
        menu(key: "actions", placement: pos) { row @wire(headless::Menu::Content) }
        tabs(key: "tabs", orientation: axis) { row @wire(headless::Tabs::Tab) }
        split_pane(key: "split", orientation: axis, min_first: 0.5rem, reset_size: 12px) { row @wire(headless::SplitPane::First); row @wire(headless::SplitPane::Handle); row @wire(headless::SplitPane::Second) }
    }
}
export component Main() {
    Panel(edge: $env.prefers_high_contrast ? .start : .bottom, alignment: .center, pos: .end_bottom, axis: .vertical, space: 8dp)
}
"#);
    let mut scene = Scene::new(
        &bundle,
        DataStore::new(),
        BundleMountOptions::default().with(|o| o.capture_properties = true),
    );
    let root = scene.mount.root();
    for scale in [1.0, 2.0] {
        let env = SurfaceEnvironment::new(ViewportMetrics::new([480.0, 240.0]), 1.0, 1.0)
            .with_hud_scale(scale)
            .with(|e| e.high_contrast = scale > 1.0);
        scene.store.set_surface_environment(&scene.tree, root, env);
        scene.flush();
        for (key, prop, expected) in [
            (
                "panel",
                "side",
                UiValue::from(if scale > 1.0 { "start" } else { "bottom" }),
            ),
            ("panel", "align", "center".into()),
            ("actions", "placement", "end_bottom".into()),
            ("tabs", "orientation", "vertical".into()),
            ("split", "orientation", "vertical".into()),
            (
                "panel",
                "placement_gap",
                UiValue::Length(Length::Px(8.0 * scale)),
            ),
            ("split", "min_first", UiValue::Length(Length::Rem(0.5))),
            ("split", "reset_size", UiValue::Length(Length::Px(12.0))),
        ] {
            let node = scene.tree.find_by_key(root, key).unwrap();
            assert_eq!(
                scene.mount.active_property(&scene.store, node, prop),
                Some(&expected),
                "{key}.{prop} at {scale}x"
            );
        }
    }
}

#[test]
fn dynamic_null_clears_background_to_default_and_can_restore_the_value() {
    let bundle = app(r##"@fret(1)
extern readonly clear: Bool = "clear"
export component Main() {
    frame &card(size: 48px, bg: clear ? null : #369)
}
"##);
    let mut store = DataStore::new();
    let clear = store.path("clear");
    assert!(store.set(clear, false.into()));
    let mut scene = Scene::new(
        &bundle,
        store,
        BundleMountOptions::default().with_extern_paths(&[clear]),
    );
    let card = scene.node("card");
    assert_eq!(scene.style("card").background, color("#369"));
    for (clear_style, expected) in [
        (true, NodeStyle::default().background),
        (false, color("#369")),
    ] {
        assert!(scene.store.set(clear, clear_style.into()));
        scene.flush();
        assert_eq!(scene.node("card"), card);
        assert_eq!(scene.style("card").background, expected);
    }
}

#[test]
fn gradient_paints_and_smooth_corners_project_and_reset_on_retained_nodes() {
    use fret_render::{GradientColorSpace, GradientView};

    let stops = "[(#c54, 0%), (#fd8, 50%), (#586, 100%)]";
    for (index, fill) in [
        format!("linear_gradient(20deg, {stops})"),
        format!("radial_gradient({stops}, (25%, 50%))"),
        format!("conic_gradient({stops}, 70deg, (40%, 60%))"),
    ]
    .into_iter()
    .enumerate()
    {
        let bundle = app(&format!(
            r##"@fret(1)
extern readonly clear: Bool = "clear"
export component Main() {{
    col {{
        frame &card(w: 80px, h: 64px, radius: 20px, corner_smoothing: clear ? 0% : 60%,
                    bg: #345, border_width: 3px, border_gradient: clear ? null : {fill})
        text &heading("Wave", font_size: 18px, text_gradient: clear ? null : {fill})
    }}
}}
"##
        ));
        let mut store = DataStore::new();
        let clear = store.path("clear");
        assert!(store.set(clear, false.into()));
        let mut scene = Scene::new(
            &bundle,
            store,
            BundleMountOptions::default().with_extern_paths(&[clear]),
        );
        let card = scene.node("card");
        let heading = scene.node("heading");
        let mut text_layout = text_cache();
        for cleared in [false, true, false] {
            let _ = scene.store.set(clear, cleared.into());
            scene.flush();
            scene.tree.layout(
                LayoutPass::new(ViewportMetrics::new([160.0, 140.0]))
                    .with_text(&mut text_layout, 1.0),
            );
            assert_eq!(scene.node("card"), card);
            assert_eq!(scene.node("heading"), heading);
            let style = scene.style("card");
            assert_eq!(
                style.corner_smoothing,
                Some(if cleared { 0.0 } else { 0.6 })
            );
            let border = style
                .decoration
                .as_ref()
                .and_then(|style| style.border_gradient.as_deref());
            let text = scene
                .tree
                .text_style(heading)
                .and_then(|style| style.gradient.as_deref());
            assert_eq!(border, text);
            assert_eq!(border.is_none(), cleared);
            if let Some(fill) = border {
                assert_eq!(fill.color_space(), GradientColorSpace::Linear);
                assert_eq!(fill.stops().len(), 3);
                assert!(matches!(
                    (index, fill.as_view()),
                    (0, GradientView::Linear { .. })
                        | (1, GradientView::Radial { .. })
                        | (2, GradientView::Conic { .. })
                ));
            }
            let bounds = scene.tree.bounds(card).unwrap();
            let hit = scene
                .tree
                .hit_test(scene.mount.root(), [bounds.x + 4.0, bounds.y + 4.0]);
            assert_eq!(hit == Some(card), !cleared);
            let mut list = DrawList::new();
            extract_draw_list(
                &scene.tree,
                scene.mount.root(),
                &mut text_layout,
                &mut PaintCache::new(),
                1.0,
                &mut list,
            );
            let quad = list
                .commands()
                .iter()
                .find_map(|command| {
                    matches!(command, DrawCmd::SdfQuad { bounds: rect, .. } if *rect == bounds)
                        .then(|| list.resolve_cmd(command).unwrap())
                })
                .unwrap();
            assert_eq!(
                quad.quad.corner_smoothing,
                scene.tree.resolved_corner_smoothing(card)
            );
            assert_eq!(
                quad.decoration.and_then(|style| style.border_gradient),
                border.map(|fill| fill.as_view())
            );
            let glyph = list
                .commands()
                .iter()
                .find_map(|command| match command {
                    DrawCmd::GlyphRun { gradient, .. } => Some(*gradient),
                    _ => None,
                })
                .expect("heading glyph run");
            assert_eq!(
                glyph
                    .and_then(|id| list.glyph_gradient(id))
                    .map(|(fill, _)| fill),
                text.map(|fill| fill.as_view())
            );
            assert!(
                list.commands()
                    .iter()
                    .all(|command| !matches!(command, DrawCmd::PushLayer { .. }))
            );
        }
    }
}

#[test]
fn explicit_boolean_node_properties_override_skin_defaults() {
    let scene = Scene::from_source(
        r#"@fret(1)
skin Defaults { visible: false; cross_stretch: true }
export component Main() {
    col {
        row &explicit(skin: Defaults, visible: true, cross_stretch: false)
        row &from_skin(skin: Defaults)
    }
}
"#,
    );
    assert_eq!(scene.style("from_skin").display_mode, DisplayMode::None);
    assert_eq!(scene.style("from_skin").align_items, AlignItems::STRETCH);
    assert_eq!(scene.style("explicit").display_mode, DisplayMode::Auto);
    assert_eq!(scene.style("explicit").align_items, AlignItems::START);
}

#[derive(Clone, Default)]
struct Prompts(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl Localizer for Prompts {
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

    fn input_prompt(&self, action: &str, _: &str, _: bool) -> Option<InputPrompt> {
        assert_eq!(action, "accept");
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(InputPrompt::new(16.0, 16.0, "Enter".into()))
    }
}

#[test]
fn event_vm_reads_current_context_and_routes_bare_component_emit() {
    let mut fs = package(
        r#"@fret(1)
tokens Metrics { step: Int = 5 }
theme boosted for Metrics { step = 17 }
action accept()
action observed(step: Int, width: Number, height: Number, reduced: Bool, white: Number, label: String)
component Trigger() {
    event snapshot(step: Int, width: Number, height: Number, reduced: Bool, white: Number, label: String)
    row(key: "trigger", w: 80px, h: 30px) {
        on click => {
            let prompt = input_prompt(accept)
            emit snapshot(step: $Metrics.step, width: $view.w / 1px, height: $view.h / 1px,
                reduced: $env.prefers_reduced_motion, white: $env.sdr_white_scale,
                label: t("ready", args: { target: "Fret" }))
        }
    }
}
export component Main() {
    col @theme(apply: $env.prefers_high_contrast ? Metrics : boosted) {
        Trigger() {
            on snapshot(step, width, height, reduced, white, label) =>
                emit observed(step: step, width: width, height: height, reduced: reduced, white: white, label: label)
        }
    }
}
"#,
        "[i18n]\ncanonical = 'en.ftl'\n",
    );
    fs.insert_text("en.ftl", "ready = Ready, { $target }!\n");
    let bundle = load(compile(&fs));
    let prompts = Prompts::default();
    let mut store = DataStore::new();
    store.set_localizer(Some(Box::new(prompts.clone())));
    let mut scene = Scene::new(
        &bundle,
        store,
        BundleMountOptions::default().with_actions(&["observed", "accept"]),
    );
    let root = scene.mount.root();
    let trigger = scene.tree.find_by_key(root, "trigger").unwrap();
    assert_eq!(scene.store.evaluation_faults(), Default::default());
    for (size, white, contrast, reduced, step) in [
        ([640.0, 480.0], 1.25, false, true, 17),
        ([800.0, 360.0], 1.75, true, false, 5),
    ] {
        let mut env = SurfaceEnvironment::new(ViewportMetrics::new(size), 1.0, 1.0);
        env.sdr_white_scale = white;
        env.high_contrast = contrast;
        scene.tree.set_reduced_motion(reduced);
        scene.store.set_surface_environment(&scene.tree, root, env);
        scene.flush();
        let before = prompts.0.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            scene
                .tree
                .trigger(trigger, &EventKind::Click, ChangeSource::Programmatic)
        );
        let actions: Vec<_> = scene
            .store
            .publish_frame(&mut scene.tree, [])
            .unwrap()
            .into_actions()
            .collect();
        let [
            UiAction::Trigger {
                action,
                payload: Some(UiValue::Object(fields)),
                ..
            },
        ] = actions.as_slice()
        else {
            panic!("expected one action from the component event, got {actions:?}");
        };
        assert_eq!(
            scene.store.action_interner().resolve(*action),
            Some("observed")
        );
        for (field, expected) in [
            ("step", UiValue::I64(step)),
            ("width", UiValue::F64(f64::from(size[0]))),
            ("height", UiValue::F64(f64::from(size[1]))),
            ("reduced", reduced.into()),
            ("white", UiValue::F64(f64::from(white))),
            ("label", "Ready, Fret!".into()),
        ] {
            assert_eq!(fields.get(field), Some(&expected), "{field}");
        }
        assert_eq!(
            prompts.0.load(std::sync::atomic::Ordering::Relaxed),
            before + 1
        );
        assert_eq!(scene.store.evaluation_faults(), Default::default());
    }
}

#[test]
fn composite_records_and_rich_spans_project_their_named_fields() {
    let mut scene = Scene::from_source(
        r##"@fret(1)
export component Main() {
    col &scope(w: 200px, h: 100px,
        inset: { top: 3px, end: 5px, bottom: 7px, start: 11px },
        split_scope: { ratio: ratio(0.5), min_split: 30px, max_split: 80px },
        border_top: { width: 2px, color: #369, style: .dashed }) {
        row(w: .fill, h: 50px) {
            frame &lead(w: .split_lead, h: 20px)
            frame(w: 1fr, h: 20px)
        }
        rich_text &label(rich([span("hi", color: #f00, font_weight: 650, font_style: .italic)]),
            text_shadow: { y: 5px, color: #369, x: -3px })
    }
}
"##,
    );
    let style = scene.style("scope");
    assert_eq!(
        [
            style.inset.top,
            style.inset.end,
            style.inset.bottom,
            style.inset.start
        ],
        [3.0, 5.0, 7.0, 11.0].map(Length::Px)
    );
    assert_eq!(style.border_width_overrides, [None, None, Some(2.0), None]);
    assert_eq!(
        style.border_color_overrides,
        [None, None, Some(color("#369")), None]
    );
    assert_eq!(style.decoration.unwrap().border_style, BorderStyle::Dashed);
    scene.layout(200.0, 100.0);
    assert_eq!(scene.tree.bounds(scene.node("lead")).unwrap().width, 80.0);
    let label = scene.node("label");
    let Some(NodeKind::RichText(rich)) = scene.tree.kind(label) else {
        panic!("expected retained rich text")
    };
    assert_eq!(rich.text(), "hi");
    let [span] = rich.spans() else {
        panic!("expected one retained span")
    };
    assert_eq!(span.range(), 0..2);
    assert_eq!(span.color(), Some(color("#f00")));
    assert_eq!(span.weight(), Some(FontWeight::new(650.0)));
    assert_eq!(span.font_style(), Some(FontStyle::Italic));

    let mut text = text_cache();
    scene
        .tree
        .layout(LayoutPass::new(ViewportMetrics::new([200.0, 100.0])).with_text(&mut text, 1.0));
    let mut list = DrawList::new();
    extract_draw_list(
        &scene.tree,
        scene.mount.root(),
        &mut text,
        &mut PaintCache::new(),
        1.0,
        &mut list,
    );
    let shadows: Vec<_> = list
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            DrawCmd::GlyphRun { offset, color, .. } if *offset != [0.0, 0.0] => {
                Some((*offset, *color))
            }
            _ => None,
        })
        .collect();
    assert_eq!(shadows, [([-3.0, 5.0], color("#369"))]);
}

#[test]
fn rich_span_letter_spacing_changes_shaped_width() {
    let mut scene = Scene::from_source(
        r#"@fret(1)
export component Main() {
    col(w: 240px, h: 120px) {
        rich_text &plain(rich([span("hello")]), w: .fit)
        rich_text &paragraph(rich([span("hello")]), w: .fit, letter_spacing: 3px)
        rich_text &run(rich([span("hello", letter_spacing: 3px)]), w: .fit)
    }
}
"#,
    );
    let mut text = text_cache();
    scene
        .tree
        .layout(LayoutPass::new(ViewportMetrics::new([240.0, 120.0])).with_text(&mut text, 1.0));
    let [plain, paragraph, run] = ["plain", "paragraph", "run"]
        .map(|name| scene.tree.bounds(scene.node(name)).unwrap().width);
    assert!(plain > 0.0 && paragraph > plain, "{plain} -> {paragraph}");
    assert_eq!(run, paragraph, "span tracking must affect the shaped run");
}

fn rom_bindings_offset(records: &[u8]) -> usize {
    // The record count precedes node headers and their variable reference/payload tails.
    let mut offset = 4;
    for _ in 0..SafeBytes::new(records).u32_le(0).unwrap() {
        let node = SafeBytes::new(&records[offset..]);
        let words = usize::from(node.u16_le(2).unwrap()) + usize::from(node.u16_le(18).unwrap());
        offset += 20 + 4 * words;
    }
    offset
}

#[test]
fn pooled_and_dynamic_background_images_share_one_color_space() {
    let (bundle, textures) = image_app(
        r#"@fret(1)
extern readonly tint: Color = "tint"
export component Main() {
    col(w: 48px, h: 96px) {
        frame(size: 48px, bg_image: { src: asset("assets/photo.png"), tint: linear_rgba(0.75, 0.5, 0.25, 0.5) })
        frame(size: 48px, bg_image: { src: asset("assets/photo.png"), tint: tint })
    }
}
"#,
    );
    // The fixture has one TemplateRom owner, whose binding records are 20 bytes each.
    let rom = bundle.section(SectionKind::TemplateRom).unwrap();
    let header = SafeBytes::new(rom);
    assert_eq!(header.u32_le(0), Some(1));
    let binding_start = 28 + rom_bindings_offset(&rom[28..]);
    let count = header.u32_le(24).unwrap() as usize;
    let pools: Vec<_> = rom[binding_start..][..count * 20]
        .as_chunks::<20>()
        .0
        .iter()
        .filter_map(|binding| {
            (bundle.string(SafeBytes::new(binding).u32_le(0).unwrap()) == Some("bg_image"))
                .then_some(binding[13])
        })
        .collect();
    assert_eq!(
        pools,
        [4, 0],
        "expected one pooled binding and one VM binding"
    );

    let mut store = DataStore::new();
    let tint = store.path("tint");
    let first = Color::from_linear(0.75, 0.5, 0.25, 0.5);
    assert!(store.set(tint, UiValue::Color(first)));
    let mut scene = Scene::new(
        &bundle,
        store,
        BundleMountOptions::default()
            .with_textures(&textures)
            .with_extern_paths(&[tint]),
    );
    scene.layout(48.0, 96.0);
    for dynamic in [first, Color::from_linear(0.25, 0.75, 0.5, 0.25)] {
        let _ = scene.store.set(tint, UiValue::Color(dynamic));
        scene.flush();
        let list = scene.draw();
        let payloads = list.paint_payloads().unwrap();
        let tints: Vec<_> = list
            .commands()
            .iter()
            .filter_map(|command| {
                let DrawCmd::Sprite {
                    paint: Some(paint),
                    texture: TextureId(7),
                    ..
                } = command
                else {
                    return None;
                };
                let image = list.texture_bg_image(*paint)?;
                let [r, g, b, a] = payloads.bg_image(image.index()).unwrap().tint_rgba;
                // The DrawList stores premultiplied linear RGBA. Recover the straight ink once.
                Some([r / a, g / a, b / a, a])
            })
            .collect();
        assert_eq!(tints, [first.to_array(), dynamic.to_array()]);
    }
}

#[test]
fn every_anim_prop_drives_keyframes_and_transitions_through_the_bundle() {
    use fret_core::behaviors::MotionProperty as Lane;

    for &property in AnimProp::ALL {
        let (from, to, lane, start, end) = match property {
            AnimProp::Opacity => ("0.25", "0.75", Lane::Opacity, 0.25, 0.75),
            AnimProp::Bg => ("#000", "#fff", Lane::Background, 0.0, 1.0),
            AnimProp::BorderColor => ("#000", "#fff", Lane::BorderColor, 0.0, 1.0),
            AnimProp::Tint => ("#000", "#fff", Lane::Tint, 0.0, 1.0),
            AnimProp::BoxShadow => (
                "{ color: #000, offset_y: 2px, blur: 1px }",
                "{ color: #000, offset_y: 6px, blur: 1px }",
                Lane::ShadowOffsetY,
                2.0,
                6.0,
            ),
            AnimProp::Color => ("#000", "#fff", Lane::TextColor, 0.0, 1.0),
            AnimProp::Transform => (
                "{ x: 2px, y: 4px }",
                "{ x: 10px, y: 12px }",
                Lane::TranslateX,
                2.0,
                10.0,
            ),
            AnimProp::X => ("2px", "10px", Lane::TranslateX, 2.0, 10.0),
            AnimProp::Y => ("4px", "12px", Lane::TranslateY, 4.0, 12.0),
            AnimProp::Rotate => (
                "0deg",
                "90deg",
                Lane::Rotation,
                0.0,
                std::f32::consts::FRAC_PI_2,
            ),
            AnimProp::SkewX => ("0deg", "30deg", Lane::SkewX, 0.0, 30.0_f32.to_radians()),
            AnimProp::SkewY => ("0deg", "30deg", Lane::SkewY, 0.0, 30.0_f32.to_radians()),
            AnimProp::RotateX => (
                "0deg",
                "45deg",
                Lane::RotateX,
                0.0,
                std::f32::consts::FRAC_PI_4,
            ),
            AnimProp::RotateY => (
                "0deg",
                "45deg",
                Lane::RotateY,
                0.0,
                std::f32::consts::FRAC_PI_4,
            ),
            AnimProp::Perspective => ("200px", "600px", Lane::Perspective, 200.0, 600.0),
            AnimProp::Scale => ("1.0", "2.0", Lane::ScaleY, 1.0, 2.0),
            AnimProp::ScaleX => ("1.0", "2.0", Lane::ScaleX, 1.0, 2.0),
            AnimProp::ScaleY => ("1.0", "2.0", Lane::ScaleY, 1.0, 2.0),
            AnimProp::Pivot => (
                "(0.25, 0.125)",
                "(0.75, 0.875)",
                Lane::OriginY,
                0.125,
                0.875,
            ),
            AnimProp::OriginX => ("0.25", "0.75", Lane::OriginX, 0.25, 0.75),
            AnimProp::OriginY => ("0.25", "0.75", Lane::OriginY, 0.25, 0.75),
        };
        let prop = property.as_str();
        let bundle = app(&format!(
            r#"@fret(1)
extern readonly changed: Bool = "changed"
keyframes sample {{ from {{ {prop}: {from} }} to {{ {prop}: {to} }} }}
export component Main() {{
    col {{
        frame &animated(size: 20px) @animation(frames: sample, track: "sample", duration: 1s, iterations: 1.5, fill: .forwards, curve: .linear)
        frame &transitioned(size: 20px, {prop}: {from}) @transition(prop: .{prop}, duration: 1s, curve: .linear) {{
            when (changed) {{ {prop}: {to} }}
        }}
    }}
}}
"#
        ));
        let mut store = DataStore::new();
        let changed = store.path("changed");
        assert!(store.set(changed, false.into()));
        let mut scene = Scene::new(
            &bundle,
            store,
            BundleMountOptions::default().with_extern_paths(&[changed]),
        );
        let animated = scene.node("animated");
        let transitioned = scene.node("transitioned");
        let check = |tree: &mut UiTree, node, progress: f32, phase: &str| {
            let expected = start + (end - start) * progress;
            let actual = tree
                .motion_sample(node, lane)
                .expect("retained motion lane")[0];
            assert!(
                (actual - expected).abs() < 1e-5,
                "{prop}, {phase}: {actual} != {expected}"
            );
        };
        assert!(scene.tree.animation_running(animated), "{prop}");
        check(&mut scene.tree, transitioned, 0.0, "resting style");
        assert!(scene.store.set(changed, true.into()));
        scene.flush();
        assert!(scene.tree.tick_animations(0.25), "{prop}");
        check(&mut scene.tree, animated, 0.25, "first cycle");
        check(&mut scene.tree, transitioned, 0.25, "transition");
        assert!(scene.tree.tick_animations(1.0), "{prop}");
        check(&mut scene.tree, animated, 0.25, "fractional cycle");
        check(&mut scene.tree, transitioned, 1.0, "settled transition");
        scene.tree.set_reduced_motion(true);
        assert!(scene.store.set(changed, false.into()));
        scene.flush();
        check(
            &mut scene.tree,
            animated,
            0.5,
            "reduced motion terminal keyframe",
        );
        check(
            &mut scene.tree,
            transitioned,
            0.0,
            "reduced motion transition",
        );
        assert!(!scene.tree.animation_running(animated), "{prop}");
        assert!(!scene.tree.animation_running(transitioned), "{prop}");
    }
}

const MOD_MANIFEST: &str = "\
[package]
name = 'projection_patch'
version = '1.0.0'
role = 'mod'
entry = 'main.fret'
[mod]
target = 'projection_host'
target_version = '>=1.0, <2.0'
";

fn mod_workspace() -> MemoryPackageFs {
    let mut fs = MemoryPackageFs::new();
    for (file, contents) in [
        ("fret.toml", "[workspace]\nmembers = ['host', 'patch']\n"),
        (
            "host/fret.toml",
            "[package]\nname = 'projection_host'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[exports]\n'.' = 'main.fret'\n",
        ),
        ("patch/fret.toml", MOD_MANIFEST),
        (
            "host/main.fret",
            r#"@fret(1)
export component Main() {
    col {
        frame &card(size: 24px) as export part card: Skin<Layout, Paint, Composite, Typography, Transform, A11y, Hit>
        frame &badge(size: 24px) as export part badge: Skin<Paint>
        icon(path: "M0 0 L8 0 L8 8 Z", size: 24px) as export part vector: Skin<Paint>
    }
}
"#,
        ),
    ] {
        fs.insert_text(file, contents);
    }
    fs
}

#[test]
fn named_material_fields_keep_their_uniform_offsets_in_apps_and_mods() {
    use fret_data::{
        runtime::BundleMaterialBinding,
        schema::{UniformDescriptor, UniformType},
    };
    use fret_render::MaterialId;

    let mut fs = mod_workspace();
    fs.insert_text(
        "host/main.fret",
        r#"@fret(1)
struct Params { z: Number; a: Number }
const initial: Params = {a: 0.25, z: 0.75}
export component Main() {
    frame &card(size: 24px) as export part card: Skin<Composite> @material("glow", params: initial)
}
"#,
    );
    fs.insert_text(
        "patch/main.fret",
        r#"@fret(1)
struct Params { z: Number; a: Number }
const replacement: Params = {a: 0.5, z: 1.0}
@mod override Main {
    part card { @material("glow", params: replacement) }
}
"#,
    );
    let options = CompileOptions::default().with_pack_mod(true);
    let output = compile_package(&fs, "host", None, &options);
    let field_names: Vec<_> = output
        .host_types
        .nominal
        .iter()
        .map(|(&id, ty)| {
            (
                id,
                ty.members()
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    let records: Vec<_> = field_names
        .iter()
        .map(|(id, names)| (*id, names.as_slice()))
        .collect();
    let app = FretBundle::from_fretb(
        output
            .fretb
            .as_deref()
            .unwrap_or_else(|| panic!("{:#?}", output.diagnostics)),
        &options.mount_profile,
    )
    .unwrap();
    let output = compile_package(&fs, "patch", None, &options);
    let bytes = output
        .fretpak
        .unwrap_or_else(|| panic!("{:#?}", output.diagnostics));
    let archive = ModArchive::from_fretpak(&bytes, &options.mount_profile).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("glow");
    assert!(store.set(path, 0.into()));
    let uniforms = [("z", 0), ("a", 4)].map(|(name, offset)| {
        UniformDescriptor::new(name.into(), UniformType::Float, offset).with_required(true)
    });
    let binding = BundleMaterialBinding::new("glow", path, &uniforms).unwrap();
    let id = MaterialId(13);
    let generation = store
        .material_registry_mut()
        .register(id, binding.layout().clone())
        .unwrap();
    assert!(store.set_registered_material(path, id, generation).unwrap());
    let mut mount = app
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with(|options| options.package = Some("projection_host"))
                .with_record_fields(&records)
                .with_materials(&[binding]),
        )
        .unwrap();

    let draw_uniforms = |tree: &mut UiTree, mount: &MountedBundle| {
        tree.layout(LayoutPass::new(ViewportMetrics::new([40.0, 40.0])));
        let mut draw = DrawList::new();
        extract_draw_list(
            tree,
            mount.root(),
            &mut TextLayoutCache::new(),
            &mut PaintCache::new(),
            1.0,
            &mut draw,
        );
        let bytes = draw
            .commands()
            .iter()
            .find_map(|command| match command {
                DrawCmd::CustomMaterial {
                    material, payload, ..
                } if *material == id => draw.material_payload(*payload),
                _ => None,
            })
            .expect("the material has a uniform payload");
        [0, 4].map(|offset| f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()))
    };
    assert_eq!(draw_uniforms(&mut tree, &mount), [0.75, 0.25]);
    mount.mount_mod(&archive, &mut tree, &mut store).unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(draw_uniforms(&mut tree, &mount), [1.0, 0.5]);
}

#[test]
fn mod_allowlist_and_part_guards_survive_section_0x0e() {
    let mut fs = mod_workspace();
    let allowed = [
        (BuiltinProp::PixelSnap, "true"),
        (BuiltinProp::BorderTopColor, "#f00"),
        (BuiltinProp::Opacity, "0.75"),
        (BuiltinProp::BlendMode, ".multiply"),
        (BuiltinProp::X, "3px"),
    ];
    let mut source = String::from("@fret(1)\n@mod override Main {\n    part card {\n");
    for (prop, value) in allowed {
        assert!(prop.is_mod_allowed(), "{prop:?}");
        writeln!(source, "        {}: {value}", prop.as_str()).unwrap();
    }
    source.push_str("        when .hover { pixel_snap: false; border_top_color: #0f0 }\n    }\n    part badge { opacity: 0.5 }\n}\n");
    fs.insert_text("patch/main.fret", source);
    let options = CompileOptions::default().with_pack_mod(true);
    let host = load(compile_package(&fs, "host", None, &options));
    let output = compile_package(&fs, "patch", None, &options);
    let bytes = output
        .fretpak
        .unwrap_or_else(|| panic!("{:#?}", output.diagnostics));
    let archive = ModArchive::from_fretpak(&bytes, &options.mount_profile).unwrap();
    let section = archive.bundle().section(SectionKind::ModOverrides).unwrap();
    assert_eq!(
        SafeBytes::new(section).u32_le(0),
        Some(2),
        "two part records"
    );
    let mut offset = 16;
    for (part, guards) in [("badge", 0), ("card", 1)] {
        let record = SafeBytes::new(&section[offset..]);
        assert_eq!(record.u64_le(0), Some(blake3_64(b"Main")));
        assert_eq!(record.u64_le(8), Some(blake3_64(part.as_bytes())));
        assert_eq!(record.u32_le(20), Some(guards), "{part} guard count");
        assert_eq!(record.u32_le(28), Some(0), "{part} has no tracks");
        if guards == 1 {
            assert_eq!(
                record.u16_le(32).map(u32::from),
                Some(PseudoState::HOVERED.bits())
            );
            assert_eq!(
                record.u16_le(34).map(u32::from),
                Some(PseudoState::DISABLED.bits())
            );
        }
        offset += 32 + 8 * guards as usize;
        offset += rom_bindings_offset(&section[offset..]);
        offset += 20 * record.u32_le(24).unwrap() as usize;
    }
    assert_eq!(offset, section.len());

    let mut scene = Scene::new(
        &host,
        DataStore::new(),
        BundleMountOptions::default().with(|options| options.package = Some("projection_host")),
    );
    let admitted = scene
        .mount
        .mount_mod(&archive, &mut scene.tree, &mut scene.store)
        .unwrap();
    assert_eq!(admitted.stale_parts(), 0);
    let card = scene.node("card");
    for (hover, edge) in [(false, "#f00"), (true, "#0f0"), (false, "#f00")] {
        scene
            .tree
            .set_pseudo_state(card, PseudoState::HOVERED, hover);
        scene.flush();
        let style = scene.style("card");
        assert_eq!(style.pixel_snap, Some(!hover));
        assert_eq!(style.border_color_overrides[2], Some(color(edge)));
        assert_eq!(style.opacity, 0.75);
        assert_eq!(style.blend_mode, BlendMode::Multiply);
        assert_eq!(
            scene
                .tree
                .motion_sample(card, fret_core::behaviors::MotionProperty::TranslateX)
                .unwrap()[0],
            3.0
        );
        assert_eq!(scene.style("badge").opacity, 0.5);
        assert_eq!(scene.style("badge").pixel_snap, None);
    }
}

fn mod_property_value(prop: BuiltinProp) -> String {
    use BuiltinProp::*;

    if let Some((_, cases)) = BUILTIN_PROPERTY_KEYWORDS
        .iter()
        .find(|&&(name, _)| name == prop.as_str())
    {
        return format!(".{}", cases[0]);
    }
    match prop {
        Bg | Tint | BorderColor | BorderStartColor | BorderEndColor | BorderLeftColor
        | BorderRightColor | BorderTopColor | BorderBottomColor | Fill | Color | CaretColor
        | SelectionColor | PlaceholderColor | TextDecorationColor => "#369",
        BgImage => r#"{ src: asset("assets/photo.png") }"#,
        Outline | TextOutline => "{ width: 1px, color: #369 }",
        PixelSnap | Visible | MirrorRtl => "true",
        Radius
        | RadiusTopStart
        | RadiusTopEnd
        | RadiusBottomStart
        | RadiusBottomEnd
        | StrokeWidth
        | BackdropBlur
        | FilterBlur
        | LetterSpacing
        | TextDecorationThickness
        | TextUnderlineOffset
        | X
        | Y => "2px",
        Opacity | CornerSmoothing | BackdropSaturation | VisibleRatio | Scale | ScaleX | ScaleY
        | OriginX | OriginY => "0.75",
        TextGradient | BorderGradient => "linear_gradient(90deg, [(#369, 0%), (#fff, 100%)])",
        BoxShadow => "{ color: #000, offset_y: 2px, blur: 1px }",
        DropShadow => "{ color: #369, x: 2px, blur: 3px }",
        ClipPath => "[(0px, 0px), (20px, 0px), (0px, 20px)]",
        ColorMatrix | Filter | TextEffect => "null",
        FontFamily => r#""Inter""#,
        FontSize => "16px",
        FontWeight => "600",
        LineHeight => "1.5x",
        Lang => r#""en""#,
        TextStyle => "{ font_size: 16px }",
        MaxLines | VisibleChars => "2",
        TextShadow => "{ color: #369, x: -3px, y: 5px }",
        Transform => "{ x: 2px }",
        Rotate => "10deg",
        Pivot => "(0.25, 0.75)",
        W => "12px",
        BorderTopWidth => "2px",
        A11yLabel | TestId => r#""Forbidden""#,
        _ if !prop.is_mod_allowed() => "null",
        _ => panic!("missing Mod fixture value for {prop:?}"),
    }
    .into()
}

#[test]
fn mod_compiler_admission_matches_the_builtin_property_allowlist() {
    let options = CompileOptions::default();
    let mut mismatches = Vec::new();
    for &prop in BuiltinProp::ALL {
        let mut fs = mod_workspace();
        if prop == BuiltinProp::BgImage {
            fs.insert_text(
                "patch/fret.toml",
                format!("{MOD_MANIFEST}\n[assets]\ninclude = ['{IMAGE}']\n"),
            );
            fs.insert_bytes(format!("patch/{IMAGE}"), image_header());
        } else if prop == BuiltinProp::FontFamily {
            fs.insert_text(
                "patch/fret.toml",
                format!("{MOD_MANIFEST}\n[fonts.families]\nInter = {{ files = ['Inter.ttf'] }}\n"),
            );
            fs.insert_bytes("patch/Inter.ttf", FONT.to_vec());
        }
        let part = match prop {
            BuiltinProp::Fill
            | BuiltinProp::StrokeWidth
            | BuiltinProp::FillRule
            | BuiltinProp::StrokeLinecap
            | BuiltinProp::StrokeLinejoin => "vector",
            _ => "card",
        };
        fs.insert_text(
            "patch/main.fret",
            format!(
                "@fret(1)\n@mod override Main {{ part {part} {{ {}: {} }} }}\n",
                prop.as_str(),
                mod_property_value(prop)
            ),
        );
        let result = compile_package(&fs, "patch", None, &options);
        let errors: Vec<_> = result
            .diagnostics
            .into_iter()
            .filter(|issue| issue.severity == Severity::Error)
            .collect();
        let matched = if prop.is_mod_allowed() {
            result.fretb.is_some() && errors.is_empty()
        } else {
            result.fretb.is_none() && errors.iter().any(|issue| issue.code == "E412")
        };
        if !matched {
            mismatches.push((prop, errors));
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

#[test]
fn mixed_unit_calc_uses_parent_viewport_and_root_font_bases() {
    let mut scene = Scene::from_source(
        r#"@fret(1)
export component Main() {
    col(w: 50vw, h: 100px) {
        frame &relative(w: 100% - 16px, h: 20px)
        frame &surface(w: 50vw + 2rem, h: 20px)
    }
}
"#,
    );
    for name in ["relative", "surface"] {
        assert!(
            matches!(
                scene.style(name).w,
                Some(AxisSizing::Length(Length::Calc(_)))
            ),
            "{name}"
        );
    }
    for (viewport, root_font, expected) in
        [(400.0, 16.0, [184.0, 232.0]), (600.0, 20.0, [284.0, 340.0])]
    {
        let metrics = ViewportMetrics::new([viewport, 200.0]).with_root_font_size(root_font);
        scene.tree.layout(LayoutPass::new(metrics));
        assert_eq!(
            ["relative", "surface"].map(|name| scene.tree.bounds(scene.node(name)).unwrap().width),
            expected
        );
    }
}

#[test]
fn size_container_rechecks_both_axes_and_live_themed_thresholds() {
    let bundle = app(r##"@fret(1)
extern readonly roomy: Bool = "roomy"
tokens Responsive { cutoff: Length = 100px }
theme spacious for Responsive { cutoff = 160px }
export component Main() {
    col &host(w: 100vw, h: 100vh) @container(axis: .size) {
        col @theme(apply: roomy ? spacious : Responsive) {
            frame &child(w: 32px, h: 20px, bg: #000) {
                when container.w >= $Responsive.cutoff && (container.h >= 80px || container.w > 180px) {
                    w: 72px
                    bg: #fff
                    opacity: container.h / 200px
                }
            }
        }
    }
}
"##);
    let mut store = DataStore::new();
    let roomy = store.path("roomy");
    assert!(store.set(roomy, false.into()));
    let mut scene = Scene::new(
        &bundle,
        store,
        BundleMountOptions::default().with_extern_paths(&[roomy]),
    );
    let child = scene.node("child");
    for (width, height, theme, active) in [
        (120.0, 100.0, false, true),
        (120.0, 60.0, false, false),
        (200.0, 60.0, false, true),
        (120.0, 100.0, true, false),
        (120.0, 100.0, false, true),
    ] {
        let _ = scene.store.set(roomy, theme.into());
        scene.flush();
        scene.layout(width, height);
        scene.flush();
        scene.layout(width, height);
        assert_eq!(scene.node("child"), child);
        let style = scene.style("child");
        let expected = if active {
            (72.0, Color::WHITE, height / 200.0)
        } else {
            (32.0, Color::BLACK, 1.0)
        };
        assert_eq!(
            (
                scene.tree.bounds(child).unwrap().width,
                style.background,
                style.opacity
            ),
            expected,
            "{width}x{height}, spacious={theme}"
        );
    }
}

#[cfg(feature = "hot-reload")]
#[test]
fn authored_semantics_apply_and_release_each_field_without_erasing_host_feedback() {
    use fret_core::semantics::{
        AriaCurrent, ControlSemantics, LiveRegion, Orientation, SemanticsFlags, SortDirection,
    };
    let source = r#"@fret(1)
state enabled: Bool = true
state sample: String? = "typed label"
export component Main() {
    col {
        text &label("Label")
        text &hint("Description")
        text_input &editor(value: "Draft") {
            when (enabled) {
                placeholder: sample
                a11y_label: sample
                a11y_description: "Author description"
                aria_busy: true
                aria_required: true
                aria_invalid: true
                aria_pressed: false
                aria_expanded: false
                aria_valuenow: 6
                aria_valuemin: 2
                aria_valuemax: 10
                aria_valuetext: "six"
                aria_live: .polite
                aria_orientation: .vertical
                aria_sort: .ascending
                aria_current: .step
                aria_roledescription: "editor field"
                aria_keyshortcuts: "Enter"
                aria_errormessage: &hint
                described_by: &hint
                labelled_by: &label
                role: .button
                test_id: "editor-a"
            }
        }
        row &hidden { when (enabled) { aria_hidden: true } }
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = fret_data::patch::mount_blueprint(
        &mut tree,
        &mut store,
        fret_data::parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let [editor, label, hint, hidden] =
        ["editor", "label", "hint", "hidden"].map(|name| mount.named_node(name).unwrap());
    let enabled = mount.state_path(None, "enabled").unwrap();
    let sample = mount.state_path(None, "sample").unwrap();
    let feedback = ControlSemantics::default().with(|semantics| semantics.controls = vec![hint]);
    tree.set_control_semantics(editor, Some(feedback.clone()));
    let assert_author = |tree: &UiTree| {
        let view = tree.authored_semantics(editor).unwrap();
        assert_eq!(view.pressed, Some(false));
        assert_eq!(view.placeholder.as_deref(), Some("typed label"));
        assert_eq!(view.label.as_deref(), Some("typed label"));
        assert_eq!(view.description.as_deref(), Some("Author description"));
        assert_eq!(view.role, SemanticsRole::Button);
        assert_eq!(view.labelled_by, Some(label));
        assert_eq!(view.described_by, Some(hint));
        assert_eq!(view.test_id.as_deref(), Some("editor-a"));
        assert_eq!(view.live, Some(LiveRegion::Polite));
        assert_eq!(view.orientation, Some(Orientation::Vertical));
        let numeric = view.numeric.unwrap();
        assert_eq!(
            [numeric.value(), numeric.min(), numeric.max()],
            [6.0, 2.0, 10.0]
        );
        assert!(
            view.flags
                .contains(SemanticsFlags::INVALID | SemanticsFlags::COLLAPSED)
        );
        let props = view.properties.as_ref().unwrap();
        assert_eq!(props.busy, Some(true));
        assert_eq!(props.required, Some(true));
        assert_eq!(props.valuetext.as_deref(), Some("six"));
        assert_eq!(props.role_description.as_deref(), Some("editor field"));
        assert_eq!(props.sort_direction, Some(SortDirection::Ascending));
        assert_eq!(props.current, Some(AriaCurrent::Step));
        assert_eq!(props.keyshortcuts.as_deref(), Some("Enter"));
        assert_eq!(props.error_message, Some(hint));
        assert!(tree.semantic_flags(hidden).contains(SemanticsFlags::HIDDEN));
    };
    let assert_restored = |tree: &UiTree| {
        let view = tree.authored_semantics(editor).cloned().unwrap_or_default();
        assert_eq!(
            tree.semantic_node(editor).unwrap().role,
            SemanticsRole::TextInput
        );
        assert_eq!(view.pressed, None);
        assert!(view.label.is_none() && view.placeholder.is_none() && view.description.is_none());
        assert!(view.live.is_none() && view.numeric.is_none() && view.orientation.is_none());
        assert!(
            view.labelled_by.is_none() && view.described_by.is_none() && view.test_id.is_none()
        );
        assert!(view.properties.is_none());
        assert!(
            !view
                .flags
                .intersects(SemanticsFlags::INVALID | SemanticsFlags::COLLAPSED)
        );
        assert!(!tree.semantic_flags(hidden).contains(SemanticsFlags::HIDDEN));
        assert!(tree.control_semantics(editor) == Some(&feedback));
        assert_eq!(tree.semantic_node(editor).unwrap().controls, [hint]);
    };
    assert_author(&tree);
    assert!(store.set(sample, UiValue::Null));
    mount.flush(&mut tree, &mut store).unwrap();
    let view = tree.authored_semantics(editor).unwrap();
    assert!(view.placeholder.is_none() && view.label.is_none());
    assert_eq!(view.described_by, Some(hint));
    assert!(store.set(sample, "typed label".into()));
    assert!(store.set(enabled, false.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_restored(&tree);
    assert!(store.set(enabled, true.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_author(&tree);
    let replacement = r#"@fret(1)
export component Main() {
    col {
        text &label("Label")
        text &hint("Description")
        text_input &editor(value: "Draft")
        row &hidden
    }
}
"#;
    fret_data::patch::patch_blueprint(
        &mut tree,
        &mut store,
        &mut mount,
        fret_data::parse_blueprint(replacement).unwrap(),
    )
    .unwrap();
    assert_eq!(mount.named_node("editor"), Some(editor));
    assert_restored(&tree);
}

#[test]
fn lexical_tokens_match_primitives_actuals_slot_roots_and_schema_boundaries() {
    use fret_core::runtime::TokenSchemaId;
    use fret_data::{ReadScopedPath, parse_blueprint, patch::mount_blueprint};
    let source = r##"@fret(1)
tokens Palette { ink: Color = #000000; filled: Bool = false }
tokens Density { span: Length = 10px }
theme caller for Palette { ink = #ff0000; filled = true }
theme inner for Palette { ink = #00ff00; filled = false }
theme foundation for Palette { ink = #0000ff; filled = false }
theme compact for Density { span = 20px }
theme roomy for Density { span = 24px }
state highlighted: Bool = true
state dense: Bool = true
component Chip(ink: Color, present: Bool = true) {
    row(bg: ink) @theme(apply: inner) { if present { text("actual") } }
}
component SlotChip() { row(bg: $Palette.ink, w: $Density.span) }
component Panel() {
    col @theme(apply: inner) {
        slot body
    }
}
export component Main() {
    col &base @theme(apply: foundation) {
        col &outer @theme(apply: highlighted ? caller : Palette) {
            row &primitive(bg: $Palette.ink)
            Chip &actual(ink: $Palette.ink, present: $Palette.filled)
            Panel &panel() { fill body { row &projected(bg: $Palette.ink); SlotChip &component() } }
            col &boundary @theme(apply: dense ? compact : roomy) { row &nested(bg: $Palette.ink, w: $Density.span) }
        }
    }
}
"##;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let [
        base,
        outer,
        primitive,
        actual,
        panel,
        projected,
        component,
        nested,
    ] = [
        "base",
        "outer",
        "primitive",
        "actual",
        "panel",
        "projected",
        "component",
        "nested",
    ]
    .map(|name| mount.named_node(name).unwrap());
    let probe = ReadScopedPath::<UiValue>::token("$Palette.ink", None);
    let fallback = ReadScopedPath::<UiValue>::token("$Palette.missing", Some("$Palette.ink"));
    assert_ne!(
        tree.node_theme_scope(nested),
        tree.node_theme_scope(primitive)
    );
    assert_eq!(
        tree.style(nested).unwrap().w,
        Some(AxisSizing::Length(Length::Px(20.0)))
    );
    assert_eq!(
        tree.style(component).unwrap().w,
        Some(AxisSizing::Length(Length::Px(10.0)))
    );
    let dense = mount.state_path(None, "dense").unwrap();
    assert!(store.set(dense, false.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.style(nested).unwrap().w,
        Some(AxisSizing::Length(Length::Px(24.0)))
    );
    let nested_context = tree.node_theme_context(nested).unwrap();
    let base_context = tree.node_theme_context(base).unwrap();
    assert_ne!(nested_context, base_context);
    let state = mount.state_path(None, "highlighted").unwrap();
    for (expected, children) in [(color("#ff0000"), 1), (color("#0000ff"), 0)] {
        for node in [primitive, actual, projected, component, nested] {
            assert_eq!(tree.style(node).unwrap().background, expected, "{node:?}");
        }
        for node in [primitive, projected, component, nested] {
            let path = probe.id_at(&store, &mount, node).unwrap();
            assert_eq!(fallback.id_at(&store, &mount, node), Some(path));
            assert_eq!(store.get(path), Some(&UiValue::Color(expected)));
            assert!(!store.set(path, UiValue::Color(Color::WHITE)));
        }
        assert_eq!(
            probe.get_at(&store, &mount, panel),
            Some(&UiValue::Color(color("#00ff00")))
        );
        assert_eq!(tree.children(actual).len(), children);
        if children == 1 {
            assert!(store.set(state, false.into()));
            mount.flush(&mut tree, &mut store).unwrap();
        }
    }
    assert_ne!(tree.node_theme_context(outer), Some(base_context));
    assert_eq!(tree.node_theme_context(nested), Some(nested_context));
    let mut contexts = [TokenSchemaId(2), TokenSchemaId(3)]
        .map(|schema| tree.node_theme_context_for_schema(nested, schema).unwrap());
    contexts.sort_by_key(|context| context.0);
    let mut expected = [base_context, nested_context];
    expected.sort_by_key(|context| context.0);
    assert_eq!(contexts, expected);
}

#[test]
fn declarative_portal_retires_freezes_and_resumes_the_same_node_on_reopen() {
    use fret_core::behaviors::MotionProperty;
    let bundle = app(r#"@fret(1)
extern readonly shown: Bool
extern readonly caption: String
keyframes fade_in { from { opacity: 0 } to { opacity: 1 } }
keyframes fade_out { from { opacity: 1 } to { opacity: 0 } }
export component Main() {
    col &host(w: 240px, h: 120px) @portal_host(space: .local, clip: .panel, modal: .local) {
        frame &panel(open: shown, w: 40px, h: 20px) @portal(to: &host)
            @animation(frames: fade_in, track: "show", duration: 100ms, curve: .linear, phase: .enter)
            @animation(frames: fade_out, track: "hide", duration: 100ms, curve: .linear, phase: .exit) {
            text &caption(caption)
        }
    }
}
"#);
    let mut store = DataStore::new();
    let shown = store.path("shown");
    let caption = store.path("caption");
    assert!(store.set(shown, false.into()));
    assert!(store.set(caption, "original".into()));
    let mut scene = Scene::new(
        &bundle,
        store,
        BundleMountOptions::default().with_extern_paths(&[shown, caption]),
    );
    let panel = scene.node("panel");
    let label = scene.node("caption");
    assert!(scene.tree.opening_id(panel).is_none());
    assert!(!scene.tree.is_exiting_snapshot(panel));
    assert!(scene.store.set(shown, true.into()));
    scene.flush();
    scene.layout(240.0, 120.0);
    let opening = scene.tree.opening_id(panel).unwrap();
    let _ = scene.tree.tick_animations(0.12);
    assert!(scene.store.set(shown, false.into()));
    assert!(scene.store.set(caption, "new".into()));
    scene.flush();
    assert_eq!(scene.tree.retained_opening_id(panel), Some(opening));
    assert!(scene.tree.opening_id(panel).is_none());
    assert!(scene.tree.is_exiting_snapshot(panel));
    assert_eq!(scene.tree.text_content(label).unwrap().as_str(), "original");
    assert!(scene.tree.tick_animations(0.035));
    let sample = |scene: &mut Scene| {
        scene
            .tree
            .motion_sample(panel, MotionProperty::Opacity)
            .unwrap()[0]
    };
    let exiting = sample(&mut scene);
    assert!(0.0 < exiting && exiting < 1.0, "{exiting}");
    assert!(scene.store.set(shown, true.into()));
    scene.flush();
    assert_ne!(scene.tree.opening_id(panel).unwrap(), opening);
    assert!(!scene.tree.is_exiting_snapshot(panel));
    assert!((sample(&mut scene) - exiting).abs() < 0.01);
    assert_eq!(scene.tree.text_content(label).unwrap().as_str(), "new");
    let _ = scene.tree.tick_animations(0.12);
    assert_eq!(sample(&mut scene), 1.0);
}

#[test]
fn visual_from_keeps_pressed_active_selected_and_tree_focus_independent() {
    let mut scene = Scene::from_source(
        r##"@fret(1)
skin Readout {
    when .pressed { bg: #ff0000 }
    when .active { opacity: 0.5 }
    when .selected && .focused { color: #00ff00 }
    when .selected && !.focused { color: #0000ff }
    when .focus_visible { border_width: 1px }
}
export component Main() {
    row {
        row &source
        row &readout(skin: Readout) @visual_from(&source, .pressed, .active, .selected, .focused, .focus_visible)
        button &outside
    }
}

"##,
    );
    let source = scene.node("source");
    let readout = scene.node("readout");
    let outside = scene.node("outside");
    let state = scene.tree.intern_state_attr_channel("test-controller");
    for (pressed, active) in [(false, false), (true, false), (false, true), (true, true)] {
        scene
            .tree
            .set_pseudo_state(source, PseudoState::ACTIVE, pressed);
        scene
            .tree
            .set_state_attr(source, state, "data-active", active.then_some("true"));
        scene.flush();
        let style = scene.tree.style(readout).unwrap();
        assert_eq!(
            style.background,
            if pressed {
                color("#ff0000")
            } else {
                Color::TRANSPARENT
            }
        );
        assert_eq!(style.opacity, if active { 0.5 } else { 1.0 });
    }
    assert!(scene.tree.set_focus_in(scene.mount.root(), outside));
    scene
        .tree
        .set_pseudo_state(source, PseudoState::SELECTED, true);
    for (focused, expected) in [(true, color("#00ff00")), (false, color("#0000ff"))] {
        scene.tree.set_state_attr(
            source,
            state,
            "data-tree-focused",
            Some(if focused { "true" } else { "false" }),
        );
        scene.flush();
        assert_eq!(scene.tree.style(readout).unwrap().text_color, expected);
        assert!(
            !scene
                .tree
                .pseudo_state(source)
                .contains(PseudoState::FOCUSED)
        );
        assert_eq!(scene.tree.focused(), Some(outside));
    }
}

#[cfg(feature = "hot-reload")]
#[test]
fn authored_focus_forwarding_and_linked_clear_release_on_gate_and_reload() {
    use fret_data::{
        parse_blueprint,
        patch::{mount_blueprint, patch_blueprint},
    };

    let source = r#"@fret(1)
state enabled: Bool = true
export component Main() {
    col {
        col &proxy(focusable: .all) {
            when (enabled) { forward_focus: &editor }
            text_input &editor(value: "Draft")
        }
        button &clear { when (enabled) { clear_text: &editor } }
    }
}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let [proxy, editor, clear] =
        ["proxy", "editor", "clear"].map(|name| mount.named_node(name).unwrap());
    let root = mount.root();
    let enabled = mount.state_path(None, "enabled").unwrap();
    let check = |tree: &mut UiTree, authored: bool| {
        assert!(tree.set_focus_in(root, proxy));
        assert_eq!(tree.focused(), Some(if authored { editor } else { proxy }));
        assert!(tree.set_focus_in(root, editor));
        tree.set_text_authoritative(editor, "Draft").unwrap();
        assert_eq!(
            tree.trigger(clear, &EventKind::Click, ChangeSource::Programmatic),
            authored
        );
        assert_eq!(
            tree.text_edit(editor).unwrap().draft(),
            if authored { "" } else { "Draft" }
        );
    };
    check(&mut tree, true);
    assert!(store.set(enabled, false.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    check(&mut tree, false);
    assert!(store.set(enabled, true.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    check(&mut tree, true);
    let replacement = source
        .replace("when (enabled) { forward_focus: &editor }", "")
        .replace(" { when (enabled) { clear_text: &editor } }", "");
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mount,
        parse_blueprint(&replacement).unwrap(),
    )
    .unwrap();
    assert_eq!(mount.named_node("editor"), Some(editor));
    check(&mut tree, false);
}

#[cfg(feature = "hot-reload")]
#[test]
fn collaborator_reload_preserves_handle_anchored_draft_ime_and_keyed_actions() {
    use fret_core::{InputEvent, text::Utf16Range};
    use fret_data::{
        parse_blueprint,
        patch::{MountOptions, patch_blueprint},
    };

    let source = r#"@fret(1)
extern readonly rows: List<RowKey>
action activate(id: RowKey) = "workspace.activate"
export component Main() {
    col &workspace {
        col &records {
            for id in rows key id {
                button { on click => emit activate(id: id) }
            }
        }
        text_input &draft(value: "Saved")
    }
}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let rows = store.path("rows");
    let keys = [7, 8, (1 << 53) + 1, u64::MAX];
    assert!(store.set(rows, UiValue::List(keys.map(UiValue::U64).into())));
    let mut mount = parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(
            &mut tree,
            &mut store,
            "Main",
            MountOptions::default().with(|options| options.track_changes = true),
        )
        .unwrap();
    let root = mount.root();
    let records = mount.named_node("records").unwrap();
    let original = tree.children(records).to_vec();
    assert_eq!(original.len(), keys.len());
    let draft = mount.named_node("draft").unwrap();
    let occupant = tree.occupant_id(draft).unwrap();
    assert!(tree.set_focus_in(root, draft));
    for event in [
        InputEvent::TextCommit(" local draft".into()),
        InputEvent::ImePreedit {
            text: "入力".into(),
            selection_utf16: Some(Utf16Range::new(1, 2)),
        },
    ] {
        assert!(tree.dispatch(root, event, Default::default()).consumed);
    }
    let edit = tree.text_edit(draft).unwrap();
    let text = edit.draft().to_owned();
    let selection = edit.selection();
    let marked = tree.marked_range_utf16(draft).unwrap();
    let updated = source.replace(
        "text_input &draft(value: \"Saved\")",
        "row { text_input &draft(value: \"Saved\", w: 160px) }",
    );
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mount,
        parse_blueprint(&updated).unwrap(),
    )
    .unwrap();
    assert_eq!(mount.named_node("draft"), Some(draft));
    assert!(occupant.is_live_in(&tree));
    assert_eq!(tree.focused(), Some(draft));
    assert_eq!(tree.marked_range_utf16(draft), Some(marked));
    assert_eq!(tree.text_edit(draft).unwrap().draft(), text);
    assert_eq!(tree.text_edit(draft).unwrap().selection(), selection);

    let order = [3, 1, 0, 2];
    assert!(store.set(
        rows,
        UiValue::List(order.map(|i| UiValue::U64(keys[i])).into())
    ));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(records), order.map(|i| original[i]));
    assert!(mount.take_delta(&mut store).reordered.contains(&records));
    assert_eq!(tree.marked_range_utf16(draft), Some(marked));
    for i in order {
        assert_eq!(mount.authored_row_key(&store, original[i]), Some(keys[i]));
        assert!(tree.trigger(original[i], &EventKind::Click, ChangeSource::Mouse));
    }
    let actions: Vec<_> = store
        .publish_frame(&mut tree, [&mut mount])
        .unwrap()
        .into_actions()
        .collect();
    assert_eq!(actions.len(), keys.len());
    for (action, i) in actions.into_iter().zip(order) {
        assert!(
            matches!(action, UiAction::Trigger { source, action, payload: Some(UiValue::Object(fields)), .. }
            if source == original[i] && fields.get("id") == Some(&UiValue::U64(keys[i])) && fields.len() == 1
                && store.action_interner().resolve(action) == Some("workspace.activate")),
            "{i}"
        );
    }
}

#[test]
fn authored_read_only_aliases_share_one_cascade_slot() {
    use fret_core::PseudoState;
    use fret_data::runtime::{BundleMountOptions, FretBundle};

    let source = r#"@fret(1)
extern readonly override_lock: Bool
skin Locked { readonly: true }
export component Main() {
    frame &inline_wins(skin: Locked, read_only: override_lock)
    frame &conditional_wins(read_only: true) {
        when override_lock { readonly: false }
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let lock = store.path("override_lock");
    assert!(store.set(lock, false.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[lock])
                .with(|o| o.capture_properties = true),
        )
        .unwrap();
    let inline = mount.named_node("inline_wins").unwrap();
    let conditional = mount.named_node("conditional_wins").unwrap();
    for state in [false, true, false] {
        let _ = store.set(lock, state.into());
        mount.flush(&mut tree, &mut store).unwrap();
        for (node, expected) in [(inline, state), (conditional, !state)] {
            assert_eq!(
                tree.pseudo_state(node).contains(PseudoState::READ_ONLY),
                expected
            );
            assert_eq!(mount.is_authored_read_only(&store, node), expected);
            for name in ["read_only", "read-only", "readonly"] {
                assert_eq!(
                    mount.active_property(&store, node, name),
                    Some(&UiValue::Bool(expected)),
                    "{name}"
                );
            }
        }
    }
}

#[test]
fn truncate_middle_and_heading_level_project_through_source_and_fretb() {
    use fret_core::text::TextOverflow;
    use fret_data::runtime::{BundleMountOptions, FretBundle};

    let source = r#"@fret(1)
extern readonly middle_mode: Bool
extern readonly active_level: Int?
export component Main() {
    col(w: 160px) {
        text &path_label("assets/models/hero_character_lod0.glb", w: 120px, truncate: middle_mode ? .middle : .ellipsis)
        text &static_middle("textures/albedo_4k_bc7.dds", w: 120px, truncate: .middle)
        text &heading_title("Section", role: .heading, heading_level: active_level)
        text &static_heading("Page", role: .heading, heading_level: 1)
    }
}"#;
    let compiled = compile(&package(source, ""));
    assert!(
        compiled
            .diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error),
        "{:#?}",
        compiled.diagnostics
    );
    let fretb_bytes = compiled.fretb.clone().expect("compiled .fretb");

    for bundle in [
        FretBundle::compile_single_module(source).unwrap(),
        FretBundle::from_fretb(&fretb_bytes, &MountProfile::default()).unwrap(),
    ] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let middle = store.path("middle_mode");
        let level = store.path("active_level");
        assert!(store.set(middle, true.into()));
        assert!(store.set(level, 2_i64.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[middle, level]),
            )
            .unwrap();
        let path_label = mount.named_node("path_label").unwrap();
        let static_middle = mount.named_node("static_middle").unwrap();
        let heading_title = mount.named_node("heading_title").unwrap();
        let static_heading = mount.named_node("static_heading").unwrap();

        let opts = tree.node_text_leaf_options(static_middle).unwrap();
        assert!(opts.truncate);
        assert_eq!(opts.text_overflow, TextOverflow::MiddleEllipsis);
        assert_eq!(
            tree.node_text_leaf_options(path_label)
                .unwrap()
                .text_overflow,
            TextOverflow::MiddleEllipsis
        );
        assert_eq!(
            tree.semantic_node(static_heading).and_then(|s| s.level),
            Some(1)
        );
        assert_eq!(
            tree.semantic_node(heading_title).and_then(|s| s.level),
            Some(2)
        );

        assert!(store.set(middle, false.into()));
        assert!(store.set(level, UiValue::Null));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.node_text_leaf_options(path_label)
                .unwrap()
                .text_overflow,
            TextOverflow::Ellipsis
        );
        assert_eq!(
            tree.semantic_node(heading_title).and_then(|s| s.level),
            None
        );
    }

    for bad in [
        "@fret(1)\nexport component Main() { text(\"Bad\", role: .heading, heading_level: 0) }\n",
        "@fret(1)\nexport component Main() { text(\"Bad\", role: .heading, heading_level: 7) }\n",
        "@fret(1)\nextern enabled: Bool\nexport component Main() { text(\"Bad\", role: .heading, heading_level: enabled ? 2 : 7) }\n",
    ] {
        let out = compile(&package(bad, ""));
        assert!(
            out.diagnostics
                .iter()
                .any(|d| d.severity == Severity::Error && d.code == "E205"),
            "expected E205 for {bad}, got {:#?}",
            out.diagnostics
        );
    }

    // Single-line truncate: .middle without max_lines defaults omitted width to ShrinkableFit
    // and stays single-line inside a narrow stretched column.
    let shrink_source = r#"@fret(1)
export component Main() {
    col(w: 120px, align_x: .stretch) {
        text &short("Hi", truncate: .middle)
        text &wrapped("alpha beta gamma delta epsilon zeta", truncate: .middle, overflow_wrap: .anywhere)
    }
}
"#;
    let compiled = compile(&package(shrink_source, ""));
    let bundle = FretBundle::from_fretb(
        compiled.fretb.as_deref().expect("compiled .fretb"),
        &MountProfile::default(),
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    tree.layout(fret_core::layout::LayoutPass::new(
        fret_core::layout::ViewportMetrics::new([200.0, 200.0]),
    ));
    let short_bounds = tree.bounds(mount.named_node("short").unwrap()).unwrap();
    let wrapped_bounds = tree.bounds(mount.named_node("wrapped").unwrap()).unwrap();
    assert!(
        short_bounds.width < 100.0,
        "short truncated text with omitted width should hug via ShrinkableFit, not stretch: {short_bounds:?}"
    );
    assert!(
        wrapped_bounds.width <= 120.5 && (wrapped_bounds.height - short_bounds.height).abs() < 1.0,
        "truncate: .middle without max_lines must stay single-line: short={short_bounds:?} wrapped={wrapped_bounds:?}"
    );
}

#[test]
fn text_render_mode_dsl_inherits_resets_and_emits_glyph_run_flags() {
    use fret_render::{DrawCmd, TextRenderMode};

    let mut text_cache = text_cache();

    let bundle = app(r#"@fret(1)
extern readonly use_crisp: Bool = "ui.use_crisp"

skin CrispSkin {
    text_render_mode: .pixel_crisp
}

component SlotCard() {
    col(text_render_mode: .pixel_crisp) {
        slot content
    }
}

export component Main() {
    col(w: 240px, h: 240px, font_size: 8px, text_render_mode: .pixel_crisp) {
        text &inherited("Crisp")
        text &override_sdf("Vector", text_render_mode: .sdf)
        text &override_mtsdf("Sharp", text_render_mode: .mtsdf)
        text &override_cov("Smooth", text_render_mode: .coverage)
        col(typography_boundary: .reset) {
            text &after_reset("Auto")
            text &from_skin("Skin", skin: CrispSkin)
            text &conditional("Cond") {
                when .hover { text_render_mode: .sdf }
            }
            SlotCard() {
                fill content {
                    text &slotted("Slot")
                }
            }
            text &reactive("Dyn", text_render_mode: use_crisp ? .pixel_crisp : .auto)
        }
    }
}
"#);
    let mut store = DataStore::new();
    let use_crisp = store.path("ui.use_crisp");
    assert!(store.set(use_crisp, UiValue::Bool(true)));
    let mut scene = Scene::new(
        &bundle,
        store,
        BundleMountOptions::default().with_extern_paths(&[use_crisp]),
    );
    let crisp = TextRenderMode::PixelCrisp {
        base_ppem: 0,
        world_aa: false,
    };

    assert_eq!(
        scene
            .tree
            .resolve_node_text_render_mode(scene.node("inherited")),
        crisp
    );
    assert_eq!(
        scene
            .tree
            .resolve_node_text_render_mode(scene.node("override_sdf")),
        TextRenderMode::Sdf
    );
    assert_eq!(
        scene
            .tree
            .resolve_node_text_render_mode(scene.node("override_mtsdf")),
        TextRenderMode::Mtsdf
    );
    assert_eq!(
        scene
            .tree
            .resolve_node_text_render_mode(scene.node("override_cov")),
        TextRenderMode::Coverage
    );
    assert_eq!(
        scene
            .tree
            .resolve_node_text_render_mode(scene.node("after_reset")),
        TextRenderMode::Auto
    );
    assert_eq!(
        scene
            .tree
            .resolve_node_text_render_mode(scene.node("from_skin")),
        crisp
    );
    assert_eq!(
        scene
            .tree
            .resolve_node_text_render_mode(scene.node("slotted")),
        crisp,
        "slot fill must inherit text_render_mode from its rendered host"
    );
    assert_eq!(
        scene
            .tree
            .resolve_node_text_render_mode(scene.node("reactive")),
        crisp
    );

    // Activate `when .hover` on &conditional and verify override engages.
    let cond = scene.node("conditional");
    scene
        .tree
        .set_pseudo_state(cond, fret_core::PseudoState::HOVERED, true);
    scene.flush();
    assert_eq!(
        scene.tree.resolve_node_text_render_mode(cond),
        TextRenderMode::Sdf
    );

    // Reactive removal: switch use_crisp -> false and verify .auto returns.
    assert!(scene.store.set(use_crisp, UiValue::Bool(false)));
    scene.flush();
    assert_eq!(
        scene
            .tree
            .resolve_node_text_render_mode(scene.node("reactive")),
        TextRenderMode::Auto
    );

    // Run real layout + DrawList extraction and verify DrawCmd::GlyphRun flags!
    scene.tree.layout(
        LayoutPass::new(ViewportMetrics::new([240.0, 240.0])).with_text(&mut text_cache, 1.0),
    );
    let mut draw_list = fret_render::DrawList::new();
    extract_draw_list(
        &scene.tree,
        scene.mount.root(),
        &mut text_cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw_list,
    );
    let modes: Vec<TextRenderMode> = draw_list
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            DrawCmd::GlyphRun { flags, .. } => Some(flags.render_mode()),
            _ => None,
        })
        .collect();
    assert_eq!(
        modes,
        vec![
            crisp,                    // inherited
            TextRenderMode::Sdf,      // override_sdf
            TextRenderMode::Mtsdf,    // override_mtsdf
            TextRenderMode::Coverage, // override_cov
            TextRenderMode::Auto,     // after_reset
            crisp,                    // from_skin
            TextRenderMode::Sdf,      // conditional (.hover active)
            crisp,                    // slotted
            TextRenderMode::Auto,     // reactive (use_crisp = false)
        ],
        "extracted GlyphRun flags must match every DSL text_render_mode"
    );

    // Exit-snapshot freezing: an exiting text leaf keeps its frozen render_mode even
    // after its parent changes text_render_mode.
    let inherited = scene.node("inherited");
    let container = scene.tree.parent(inherited).expect("parent container");
    assert!(scene.tree.reserve_exit_snapshots(4));
    assert!(scene.tree.begin_exit_snapshot(inherited, 1).is_some());
    scene
        .tree
        .set_node_text_render_mode(container, Some(TextRenderMode::Sdf));
    assert_eq!(
        scene.tree.resolve_node_text_render_mode(inherited),
        crisp,
        "exiting text snapshot must preserve its frozen text_render_mode"
    );
}

#[test]
fn text_box_trim_dsl_projects_all_modes_conditionally_and_reactively() {
    use fret_core::text::TextBoxTrim;

    let mut scene = mount_with_inputs(
        r#"@fret(1)
extern readonly use_cap: Bool

skin AvatarText {
    text_box_trim: .cap_alphabetic
}

export component Main() {
    col(w: 200px, h: 200px) {
        text &trim_auto("OS", text_box_trim: .auto)
        text &trim_none("OS", text_box_trim: .none)
        text &trim_cap_alpha("OS", text_box_trim: .cap_alphabetic)
        text &trim_cap_base("OS", text_box_trim: .cap_baseline)
        text &trim_null("OS", text_box_trim: null)
        text &trim_skin("OS", skin: AvatarText)
        text &trim_cond("OS", text_box_trim: .none) {
            when .hover { text_box_trim: .cap_baseline }
        }
        text &trim_reactive("OS", text_box_trim: use_cap ? .cap_alphabetic : .none)
    }
}
"#,
        &[("use_cap", UiValue::Bool(true))],
    );

    let trim_of = |scene: &MountedScene, name: &str| {
        scene
            .tree
            .text_style(scene.node(name))
            .map_or(TextBoxTrim::Auto, |s| s.text_box_trim)
    };

    assert_eq!(trim_of(&scene, "trim_auto"), TextBoxTrim::Auto);
    assert_eq!(trim_of(&scene, "trim_none"), TextBoxTrim::None);
    assert_eq!(
        trim_of(&scene, "trim_cap_alpha"),
        TextBoxTrim::CapAlphabetic
    );
    assert_eq!(trim_of(&scene, "trim_cap_base"), TextBoxTrim::CapBaseline);
    assert_eq!(trim_of(&scene, "trim_null"), TextBoxTrim::Auto);
    assert_eq!(trim_of(&scene, "trim_skin"), TextBoxTrim::CapAlphabetic);
    assert_eq!(trim_of(&scene, "trim_cond"), TextBoxTrim::None);
    assert_eq!(trim_of(&scene, "trim_reactive"), TextBoxTrim::CapAlphabetic);

    let cond = scene.node("trim_cond");
    scene
        .tree
        .set_pseudo_state(cond, PseudoState::HOVERED, true);
    scene.flush();
    assert_eq!(trim_of(&scene, "trim_cond"), TextBoxTrim::CapBaseline);

    scene.set("use_cap", UiValue::Bool(false));
    scene.flush();
    assert_eq!(trim_of(&scene, "trim_reactive"), TextBoxTrim::None);
}

#[test]
fn image_and_sprite_unify_src_nine_slice_and_radial_fill_in_any_order() {
    let (bundle, textures) = image_app(
        r#"@fret(1)
export component Main() {
    col {
        image &img_nine(
            nine_slice: { start: 1px, top: 2px, end: 3px, bottom: 4px },
            nine_slice_x: .tile,
            radial_fill: 0.75,
            sampling: .nearest,
            src: asset("assets/photo.png"),
        )
        sprite &spr_src(
            src: asset("assets/photo.png"),
            nine_slice: { start: 5px, top: 6px, end: 7px, bottom: 8px },
            radial_fill: 0.5,
            sampling: .nearest,
        )
        nine_slice &ns_src(
            src: asset("assets/photo.png"),
            nine_slice: { start: 9px, top: 10px, end: 11px, bottom: 12px },
            omit_center: true,
        )
        image &img_rtl(
            direction: .rtl,
            src: asset("assets/photo.png"),
            nine_slice: { start: 1px, top: 2px, end: 3px, bottom: 4px },
        )
    }
}
"#,
    );
    let scene = Scene::new(
        &bundle,
        DataStore::new(),
        BundleMountOptions::default().with_textures(&textures),
    );

    for (name, expected_edges, expected_radial) in [
        ("img_nine", [1.0, 2.0, 3.0, 4.0], Some(0.75)),
        ("spr_src", [5.0, 6.0, 7.0, 8.0], Some(0.5)),
        ("ns_src", [9.0, 10.0, 11.0, 12.0], None),
        ("img_rtl", [3.0, 2.0, 1.0, 4.0], None),
    ] {
        let id = scene.node(name);
        let Some(NodeKind::Sprite {
            texture,
            nine_slice,
            ..
        }) = scene.tree.kind(id)
        else {
            panic!(
                "{name} should project to NodeKind::Sprite, got {:?}",
                scene.tree.kind(id)
            );
        };
        assert_eq!(*texture, TextureId(7), "{name} texture");
        let insets = nine_slice.unwrap_or_else(|| panic!("{name} missing nine_slice"));
        assert_eq!(
            [insets.left, insets.top, insets.right, insets.bottom],
            expected_edges,
            "{name} nine_slice edges (left, top, right, bottom)"
        );
        assert_eq!(
            scene.tree.sprite_radial_fill(id).map(|r| r.amount()),
            expected_radial,
            "{name} radial_fill"
        );
    }
    assert_eq!(
        scene
            .tree
            .nine_slice_style(scene.node("img_nine"))
            .horizontal_stretch,
        fret_render::AxisStretchMode::Tile
    );
    assert!(
        scene
            .tree
            .nine_slice_style(scene.node("ns_src"))
            .omit_center
    );
    assert_eq!(
        scene.style("img_nine").texture_sampling,
        TextureSampling::Nearest
    );
}

#[test]
fn image_async_lifecycle_preserves_nine_slice_radial_fill_fallback_and_null_reset() {
    use fret_core::TextureResolution;
    use fret_data::asset::AssetUri;
    use fret_render::{AxisStretchMode, NineSliceInsets};

    let (bundle, _) = image_app(
        r#"@fret(1)
extern readonly show_tex: Bool = "ui.show_tex"

export component Main() {
    col {
        image &async_img(
            src: asset("assets/photo.png"),
            nine_slice: { start: 1px, top: 2px, end: 3px, bottom: 4px },
            nine_slice_x: .tile,
            omit_center: true,
            radial_fill: 0.5,
        )
        image &tex_img(
            texture: show_tex ? asset("assets/photo.png") : null,
            nine_slice: { start: 2px, top: 3px, end: 4px, bottom: 5px },
        )
        image &fallback_img(
            src: asset("assets/photo.png"),
            fallback_color: #336699,
            nine_slice: { start: 1px, top: 2px, end: 3px, bottom: 4px },
            radial_fill: 0.25,
        )
    }
}
"#,
    );
    let mut store = DataStore::new();
    let show_tex = store.path("ui.show_tex");
    assert!(store.set(show_tex, UiValue::Bool(true)));
    let mut scene = Scene::new(
        &bundle,
        store,
        BundleMountOptions::default().with_extern_paths(&[show_tex]),
    );

    let async_img = scene.node("async_img");
    let tex_img = scene.node("tex_img");
    let fallback_img = scene.node("fallback_img");
    let photo_uri = AssetUri::new(
        scene
            .mount
            .asset_uri(&scene.store, async_img, "src")
            .expect("asset uri"),
    )
    .expect("valid uri");

    // 1. Unpublished: no-fallback images start as Box; fallback_img starts as Sprite so fallback renders.
    assert_eq!(scene.tree.kind(async_img), Some(&NodeKind::Box));
    assert_eq!(scene.tree.kind(tex_img), Some(&NodeKind::Box));
    assert!(matches!(
        scene.tree.kind(fallback_img),
        Some(NodeKind::Sprite {
            texture: TextureId(0),
            nine_slice: Some(NineSliceInsets {
                left: 1.0,
                top: 2.0,
                right: 3.0,
                bottom: 4.0,
                ..
            }),
            ..
        })
    ));

    // 2. Unpublished -> Ready promotes optional images to Sprite while preserving
    // asymmetric nine_slice, nine_slice_style, and radial_fill!
    assert!(
        scene
            .store
            .set_texture_resolution(&photo_uri, TextureResolution::Ready(TextureId(41)))
    );
    scene.flush();
    assert!(matches!(
        scene.tree.kind(async_img),
        Some(NodeKind::Sprite {
            texture: TextureId(41),
            nine_slice: Some(NineSliceInsets {
                left: 1.0,
                top: 2.0,
                right: 3.0,
                bottom: 4.0,
                ..
            }),
            ..
        })
    ));
    assert_eq!(
        scene.tree.nine_slice_style(async_img).horizontal_stretch,
        AxisStretchMode::Tile
    );
    assert!(scene.tree.nine_slice_style(async_img).omit_center);
    assert_eq!(
        scene.tree.sprite_radial_fill(async_img).map(|r| r.amount()),
        Some(0.5)
    );
    assert!(matches!(
        scene.tree.kind(tex_img),
        Some(NodeKind::Sprite {
            texture: TextureId(41),
            nine_slice: Some(NineSliceInsets {
                left: 2.0,
                top: 3.0,
                right: 4.0,
                bottom: 5.0,
                ..
            }),
            ..
        })
    ));

    // 3. Ready -> Error -> Loading -> Ready preserves all properties across every transition.
    assert!(
        scene
            .store
            .set_texture_resolution(&photo_uri, TextureResolution::Error)
    );
    scene.flush();
    assert!(matches!(
        scene.tree.kind(async_img),
        Some(NodeKind::Sprite {
            texture: TextureId(0),
            nine_slice: Some(NineSliceInsets {
                left: 1.0,
                top: 2.0,
                right: 3.0,
                bottom: 4.0,
                ..
            }),
            ..
        })
    ));
    assert!(
        scene
            .store
            .set_texture_resolution(&photo_uri, TextureResolution::Loading)
    );
    scene.flush();
    assert!(matches!(
        scene.tree.kind(async_img),
        Some(NodeKind::Sprite {
            texture: TextureId(0),
            nine_slice: Some(NineSliceInsets {
                left: 1.0,
                top: 2.0,
                right: 3.0,
                bottom: 4.0,
                ..
            }),
            ..
        })
    ));
    assert!(
        scene
            .store
            .set_texture_resolution(&photo_uri, TextureResolution::Ready(TextureId(42)))
    );
    scene.flush();
    assert!(matches!(
        scene.tree.kind(async_img),
        Some(NodeKind::Sprite {
            texture: TextureId(42),
            nine_slice: Some(NineSliceInsets {
                left: 1.0,
                top: 2.0,
                right: 3.0,
                bottom: 4.0,
                ..
            }),
            ..
        })
    ));
    assert_eq!(
        scene.tree.sprite_radial_fill(async_img).map(|r| r.amount()),
        Some(0.5)
    );

    // 4. Setting `texture: null` on &tex_img resets it cleanly back to NodeKind::Box.
    assert!(scene.store.set(show_tex, UiValue::Bool(false)));
    scene.flush();
    assert_eq!(scene.tree.kind(tex_img), Some(&NodeKind::Box));
}
