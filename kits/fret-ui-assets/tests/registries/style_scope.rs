use std::collections::BTreeMap;

use fret_core::{
    UiTree,
    layout::{AxisSizing, Length},
    semantics::SemanticsRole,
};
use fret_data::{BlueprintDraft, DataStore, MountId, SandboxPolicy, UiValue, patch::MountOptions};
use fret_test::{Finder, FretTester};

use crate::{
    craft_harness::record,
    fixtures::{RegistryFixture, keyed, mount_studio_component, set_list, tags, text},
    gallery::{APP_SIZE, STUDIO_SIZE, mount_gallery, revision, studio_workspace},
    package_fixtures,
    palette::registry_palette,
};

#[test]
fn private_rules_follow_authored_nodes_through_wrappers_and_slots() {
    let mut pack = RegistryFixture::read("app");
    pack.replace(
        "container.fret",
        r#"@fret(1)

skin ScopedSkin {
    w: 20px
}

export component Container(...root: Props<Paint>) {
    col &shell(key: "shell", skin: ScopedSkin, ...root) {
        slot {}
    }
}
"#
        .into(),
    );
    pack.replace(
        "component.fret",
        r#"@fret(1)

import "./container.fret"

skin ScopedSkin {
    w: 40px
    h: 24px
}

export component Component(...root: Props<Paint>) {
    Container(...root) {
        fill {
            frame &authored(key: "authored", skin: ScopedSkin)
            slot {}
        }
    }
}
"#
        .into(),
    );
    pack.replace(
        "scopes.fret",
        r#"@fret(1)

import "./component.fret"

skin ScopedSkin {
    w: 60px
}

export component Fixture() {
    Component &component(opacity: 0.5) {
        frame &caller(key: "caller", skin: ScopedSkin)
    }
}
"#
        .into(),
    );
    let tester =
        FretTester::mount(pack.load("scopes.fret"), "Fixture", (200.0, 100.0), &tags()).unwrap();
    for (key, width) in [("shell", 20.0), ("authored", 40.0), ("caller", 60.0)] {
        assert_eq!(
            tester.tree.style(keyed(&tester, key)).unwrap().w,
            Some(AxisSizing::Length(Length::Px(width))),
            "{key}"
        );
    }
    assert_eq!(
        tester.tree.style(keyed(&tester, "shell")).unwrap().opacity,
        0.5
    );
    assert_eq!(tester.tree.style(keyed(&tester, "shell")).unwrap().h, None);
    assert_eq!(
        tester.tree.style(keyed(&tester, "authored")).unwrap().h,
        Some(AxisSizing::Length(Length::Px(24.0)))
    );
}

#[test]
fn app_select_and_command_results_keep_their_chrome() {
    let mut pack = RegistryFixture::read("app");
    let mut tester = mount_gallery(
        revision(&mut pack, "light", APP_SIZE, false),
        APP_SIZE,
        false,
    );
    let tree = &tester.tree;
    let trigger = keyed(&tester, "select_trigger");
    let value = keyed(&tester, "select_value");
    let style = tree.style(trigger).unwrap();
    let palette = registry_palette("app", "light");
    // The label fills the space between the leading gutter and the chevron.
    assert_eq!(tree.style(value).unwrap().w, Some(AxisSizing::Fr(1.0)));
    assert_eq!(style.background, palette("$surface.input"));
    assert_eq!(style.border_color, palette("$border.input"));
    assert_eq!(style.border_width, 1.0);
    let trigger_bounds = tree.bounds(trigger).unwrap();
    let value_bounds = tree.bounds(value).unwrap();
    let [caption, chevron] = tree.children(trigger) else {
        panic!("expected a label and a chevron in the Select trigger");
    };
    assert_eq!(*caption, value);
    let chevron_bounds = tree.bounds(*chevron).unwrap();
    assert_eq!(
        trigger_bounds.width,
        tree.bounds(keyed(&tester, "select")).unwrap().width
    );
    let leading_gutter = value_bounds.x - trigger_bounds.x;
    let trailing_gutter =
        (trigger_bounds.x + trigger_bounds.width) - (chevron_bounds.x + chevron_bounds.width);
    assert!(leading_gutter > 1.0);
    assert!(value_bounds.x + value_bounds.width <= chevron_bounds.x);
    assert!((leading_gutter - trailing_gutter).abs() < 1.0);

    let open = tester.store.path("showcase.palette_open");
    set_list(
        &mut tester.store,
        "showcase.palette_results",
        [(1u64, "Export PNG"), (2, "Export JPEG")].map(|(id, label)| {
            record([
                ("id", id.into()),
                ("label", text(label)),
                ("disabled", false.into()),
                ("shortcut", UiValue::Null),
                ("detail", UiValue::Null),
                ("disabled_reason", UiValue::Null),
                ("icon", UiValue::Null),
                ("keywords", UiValue::Null),
                ("always_visible", false.into()),
                ("has_submenu", false.into()),
            ])
        }),
    );
    assert!(tester.store.set(open, true.into()));
    tester.pump_until_settled().unwrap();
    let palette_panel = tester
        .tree
        .find_by_key(tester.root(), "command_palette_panel");
    assert!(palette_panel.is_some(), "expected a command results panel");
    let panel = palette_panel.unwrap();
    let mount = tester.mounted().unwrap();
    let host = mount
        .live_nodes()
        .find(|&node| mount.tag(node) == Some("command_palette"))
        .unwrap();
    assert!(
        tester.tree.is_painted(panel),
        "expected the command results panel to open: open={:?}, presentation={:?}, request={:?}",
        mount.active_prop(&tester.store, host, "open"),
        tester
            .base
            .collection(tester.base.control(host).unwrap())
            .unwrap()
            .open_state(&tester.tree),
        tester
            .store
            .has_deliverable_event(&tester.tree, panel, &fret_core::EventKind::Dismiss)
    );
    let snapshot = tester.snapshot();
    let tree = &tester.tree;
    for label in ["Export PNG", "Export JPEG"] {
        let [result] = Finder::Label(label)
            .and(Finder::Role(fret_core::semantics::SemanticsRole::Option))
            .find(&snapshot)
            .try_into()
            .unwrap_or_else(|nodes: Vec<_>| {
                panic!("expected an option named {label}, got {nodes:?}")
            });
        let style = tree.style(result).unwrap();
        assert!(
            matches!(
                style.h,
                Some(AxisSizing::BoundedFit {
                    min: Length::Px(32.0),
                    ..
                })
            ),
            "{label}"
        );
        assert!(style.padding.top != Length::Px(0.0), "{label}");
        assert_eq!(style.text_color, palette("$text.primary"), "{label}");
    }
}

fn assert_studio_panel_headers(theme: &str) {
    let mut pack = RegistryFixture::read("studio");
    let tester = mount_gallery(studio_workspace(&mut pack, theme), STUDIO_SIZE, false);
    let palette = registry_palette("studio", theme);
    let tree = &tester.tree;
    let snapshot = tester.snapshot();
    let mount = tester.mounted().unwrap();
    for panel in ["outliner", "asset_browser", "console"] {
        let [panel_root] = snapshot
            .nodes
            .iter()
            .filter_map(|node| (mount.part(node.id) == Some(panel)).then_some(node.id))
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let child_part = |parent, name| {
            let [node] = tree
                .children(parent)
                .iter()
                .copied()
                .filter(|&node| mount.part(node) == Some(name))
                .collect::<Vec<_>>()
                .try_into()
                .unwrap_or_else(|found| panic!("{panel} {theme}: expected one {name}: {found:?}"));
            node
        };
        let header = child_part(panel_root, "header");
        let title = child_part(header, "title");
        let header_style = tree.style(header).unwrap();
        let title_style = tree.style(title).unwrap();
        assert_eq!(
            header_style.background,
            palette("$surface.section"),
            "{panel} {theme}"
        );
        assert_eq!(
            header_style.border_color,
            palette("$border.default"),
            "{panel} {theme}"
        );
        assert_eq!(
            title_style.text_color,
            palette("$text.primary"),
            "{panel} {theme}"
        );
        assert_eq!(title_style.w, Some(AxisSizing::Fr(1.0)), "{panel} {theme}");
        let header_bounds = tree.bounds(header).unwrap();
        let title_bounds = tree.bounds(title).unwrap();
        assert_eq!(header_bounds.height, 24.0, "{panel} {theme}");
        assert!(title_bounds.x > header_bounds.x, "{panel} {theme}");
        assert!(
            title_bounds.width > 0.0 && title_bounds.width < header_bounds.width,
            "{panel} {theme}"
        );
        if panel == "console" {
            let [clear] = Finder::Label("Clear")
                .and(Finder::Role(SemanticsRole::Button))
                .within(Finder::Id(header))
                .find(&snapshot)
                .try_into()
                .unwrap();
            let clear = tree.bounds(clear).unwrap();
            assert!(clear.x >= title_bounds.x + title_bounds.width);
            assert!(clear.x + clear.width < header_bounds.x + header_bounds.width);
        }
    }
}

#[test]
fn studio_panel_headers_keep_their_layout_and_palette_in_light() {
    assert_studio_panel_headers("light");
}

#[test]
fn studio_panel_headers_keep_their_layout_and_palette_in_dark() {
    assert_studio_panel_headers("dark");
}

#[test]
fn studio_panel_headers_keep_their_layout_and_palette_in_high_contrast() {
    assert_studio_panel_headers("high-contrast");
}

#[test]
fn studio_log_details_align_with_the_message_column() {
    let mut store = DataStore::new();
    let entry = store.path("entry");
    assert!(store.set(
        entry,
        record([
            ("id", 1u64.into()),
            ("time", text("09:41:03")),
            ("level", 0u64.into()), // LogSeverity.Info
            ("level_label", UiValue::Null),
            ("message", text("Texture pack offline")),
            ("detail", text("Retrying with local preview")),
            ("repeats", 3.into()),
        ]),
    ));
    let tester = mount_studio_component(
        r#"
        col(key: "log_rows", w: 100%, text_style: $StudioTokens.font.body) {
            LogRow(entry: entry ?? {}, key: "ltr")
            col(w: 100%, direction: .rtl) {
                LogRow(entry: entry ?? {}, key: "rtl")
            }
            LogRow(key: "plain")
        }
        "#,
        store,
    );
    let tree = &tester.tree;
    let [ltr, rtl_wrapper, plain] = tree
        .children(keyed(&tester, "log_rows"))
        .try_into()
        .unwrap();
    let [rtl] = tree.children(rtl_wrapper) else {
        panic!("expected one RTL log row");
    };
    for (key, row) in [("ltr", ltr), ("rtl", *rtl)] {
        let part_node = |name| {
            let [node] = package_fixtures::parts(&tester, name)
                .filter(|&node| {
                    std::iter::successors(tree.parent(node), |&node| tree.parent(node))
                        .any(|parent| parent == row)
                })
                .collect::<Vec<_>>()
                .try_into()
                .unwrap_or_else(|found| panic!("{key}: expected one {name}: {found:?}"));
            node
        };
        let bounds = |name| tree.bounds(part_node(name)).unwrap();
        let message_node = part_node("message");
        let message = tree.bounds(message_node).unwrap();
        let summary = tree.bounds(tree.parent(message_node).unwrap()).unwrap();
        let time = bounds("time");
        let severity = bounds("severity");
        let detail = bounds("detail");
        let repeat = bounds("repeats");
        let mid_y = |rect: fret_render::Rect| rect.y + rect.height * 0.5;
        assert_eq!(summary.height, 24.0, "{key}");
        assert!(
            (mid_y(message) - mid_y(summary)).abs() <= 1.0,
            "{key}: message ({message:?}) should center vertically inside summary row ({summary:?})"
        );
        assert!(
            (mid_y(time) - mid_y(summary)).abs() <= 1.0,
            "{key}: time ({time:?}) should stay centered on the first line ({summary:?})"
        );
        assert!(
            (mid_y(severity) - mid_y(summary)).abs() <= 1.0,
            "{key}: severity ({severity:?}) should stay centered on the first line ({summary:?})"
        );
        assert_eq!(detail.y, summary.y + summary.height, "{key}");
        assert_eq!(tree.bounds(row).unwrap().height, 40.0, "{key}");
        if key == "rtl" {
            assert!(time.x > message.x);
            assert_eq!(detail.x + detail.width, message.x + message.width);
            assert_eq!(detail.x, repeat.x);
        } else {
            assert!(time.x < message.x);
            assert_eq!(detail.x, message.x);
            assert_eq!(detail.x + detail.width, repeat.x + repeat.width);
        }
    }
    assert_eq!(tree.bounds(plain).unwrap().height, 24.0);
}

#[test]
fn slider_and_select_scoped_styles_pass_sandbox_and_binding_generation() {
    let controls = r#"extern level: Number

extern mode: String?

extern readonly modes: List<String>

export component Main() {
    col @theme(apply: light) {
        Slider(label: "Level", value <=> level)
        Select(label: "Mode", items: modes, value <=> mode)
    }
}
"#;
    let source = package_fixtures::fixture(&format!(
        r#"@fret(1)

import {{ Select, Slider }} from "@fret_ui/app/core"

import {{ light }} from "@fret_ui/app/themes"

{controls}"#,
    ));
    let expected = ["level", "mode", "modes"];
    let module = source.clone().compile(&tags()).unwrap();
    let channels: BTreeMap<_, _> = module
        .public_bundle_externs()
        .unwrap()
        .into_iter()
        .map(|(name, readonly, _)| (name, !readonly))
        .collect();
    let expected_channels = BTreeMap::from([("level", true), ("mode", true), ("modes", false)]);
    assert_eq!(channels, expected_channels);
    let bindings = fret_bindgen::generate(
        &source,
        &fret_bindgen::Options::default().with(|options| {
            options.entry = Some("Main".into());
            options.custom_tags = tags();
        }),
    )
    .unwrap();
    let generated: BTreeMap<_, _> = bindings
        .manifest
        .paths
        .iter()
        .map(|path| (path.name.as_str(), path.writable))
        .collect();
    assert_eq!(generated, expected_channels);
    assert!(
        expected
            .iter()
            .all(|path| bindings.code.contains(&format!("\"{path}\"")))
    );
    assert!(
        ["stop", "option", "value"]
            .into_iter()
            .all(|name| !bindings.code.contains(&format!("\"{name}\"")))
    );

    let id = MountId("mod.controls".into());
    let mut policy = SandboxPolicy::for_mount(id.clone());
    for path in expected {
        policy.allow_read(path);
    }
    policy.gpu_surface = Some(fret_data::GpuSurfaceBounds {
        attachment_extent: [256, 256],
        max_scale: 1.0,
        max_samples_per_pixel: std::num::NonZeroU32::MIN,
    });
    policy.allow_write("level");
    policy.allow_write("mode");
    for asset in ["fonts/InterVariable.ttf", "fonts/JetBrainsMonoVariable.ttf"] {
        policy.allow_asset(asset);
    }
    // The bundle carries every asset in the imported Icons token schema.
    for icon in [
        "arrow_down",
        "arrow_left",
        "arrow_right",
        "arrow_up",
        "camera",
        "check",
        "chevron_down",
        "chevron_left",
        "chevron_right",
        "chevron_up",
        "close",
        "copy",
        "dock_close",
        "dock_float",
        "edit",
        "error",
        "external_link",
        "eye",
        "eye_off",
        "file",
        "filter",
        "folder",
        "folder_open",
        "home",
        "info",
        "key_backspace",
        "key_caps_lock",
        "key_command",
        "key_control",
        "key_enter",
        "key_escape",
        "key_option",
        "key_shift",
        "key_space",
        "key_tab",
        "keyframe",
        "layers",
        "light",
        "loader",
        "lock",
        "material",
        "menu",
        "mesh",
        "minus",
        "more_horizontal",
        "more_vertical",
        "move_tool",
        "palette",
        "paste",
        "pause",
        "pin",
        "play",
        "plus",
        "point_light",
        "prefab",
        "redo",
        "refresh",
        "reset",
        "rotate_tool",
        "scale_tool",
        "scene",
        "search",
        "select",
        "settings",
        "sliders",
        "sort",
        "sparkles",
        "stop",
        "success",
        "terminal",
        "texture",
        "trash",
        "undo",
        "unlock",
        "volume_off",
        "warning",
    ] {
        policy.allow_asset(format!("assets/icons/{icon}.svg"));
    }
    policy.allow_asset("cues/click.wav");
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let level = store.key::<f64>("level");
    assert!(store.set_typed(level, 2.0));
    let mode = store.path("mode");
    let _ = store.set(mode, text("B"));
    set_list(&mut store, "modes", ["A", "B"].map(text));
    BlueprintDraft::new(source)
        .mount_with_tags(
            &mut tree,
            &mut store,
            "Main",
            MountOptions {
                namespace: Some(id),
                ..Default::default()
            },
            &policy,
            &tags(),
        )
        .unwrap();
}

#[test]
fn app_command_search_and_options_honor_pointer_targets() {
    use crate::craft_harness::{SceneBuilder, required_bounds};
    for (input, body) in [
        (
            "command_palette_search",
            r#"CommandPalette(open <=> opened, items: [{id: 1u64, label: "Run"}])"#,
        ),
        (
            "command_input",
            r#"CommandDialog(open <=> opened) {
            CommandInput(query <=> query)
            CommandList { CommandItem(value: "run", label: "Run") }
        }"#,
        ),
    ] {
        let source = format!(
            r#"@fret(1)
import "@fret_ui/app"
export component Scene() {{
    state opened: Bool = true
    state query: String = ""
    stack(w: 100vw,h: 100vh) @portal_host(space: .local, clip: .surface, modal: .local) {{
        col(size: 100%) @theme(apply: [light,nova]) {{ {body} }}
    }}
}}"#
        );
        for coarse in [false, true] {
            let builder = SceneBuilder::new(&source, [640, 480]);
            let ui = if coarse {
                builder.pointer_coarse()
            } else {
                builder
            }
            .mount();
            let search = keyed(&ui, input);
            let option = package_fixtures::parts(&ui, "option")
                .find(|&id| ui.tree.is_painted(id))
                .unwrap();
            for id in [search, ui.tree.parent(search).unwrap(), option] {
                let b = required_bounds(&ui, id);
                assert_eq!(
                    b.height,
                    if coarse { 44. } else { 32. },
                    "{input} coarse={coarse} {id:?}"
                );
            }
        }
    }
}

#[test]
fn app_virtual_command_option_uses_the_same_pointer_floor() {
    use crate::craft_harness::{compile_scene, required_bounds, surface_environment};
    use fret_data::{
        ValueKey,
        patch::{EnvironmentScope, KeyedVecAdapter, VirtualAdapters, VirtualRowSize},
    };
    let module = compile_scene(
        r#"@fret(1)
import { CommandPalette, CommandOptionData, nova } from "@fret_ui/app"
extern readonly commands: VirtualAdapter<CommandOptionData>? = "commands"
export component Scene() {
    state opened: Bool = true
    col(w: 100vw, h: 100vh) @theme(apply: nova) {
        CommandPalette(open <=> opened, presentation: .Embedded, show_trigger: false,
            virtualized: true, variable_height: true, adapter: commands)
    }
}"#,
        "variable command rows",
    );
    let mut rows = KeyedVecAdapter::new(
        1,
        vec![1u64, 2],
        VirtualRowSize::Estimated(36.),
        |&id| ValueKey::U64(id),
        |&id| {
            Some(record([
                ("id", id.into()),
                ("label", format!("Command {id}").into()),
                ("disabled", false.into()),
                ("shortcut", UiValue::Null),
                ("detail", UiValue::Null),
                ("disabled_reason", UiValue::Null),
                ("icon", UiValue::Null),
                ("keywords", UiValue::Null),
                ("always_visible", false.into()),
                ("has_submenu", false.into()),
            ]))
        },
    );
    rows.set_visible(0..2).unwrap();
    for coarse in [false, true] {
        let mut adapters = VirtualAdapters::default();
        adapters
            .insert("commands", rows.snapshot().unwrap())
            .unwrap();
        let size = [480., 360.];
        let env = surface_environment(size).with(|env| {
            env.pointer_coarse = coarse;
            env.reduced_motion = Some(true);
        });
        let mut ui = FretTester::mount_compiled(
            module.clone(),
            "Scene",
            size.into(),
            DataStore::new(),
            MountOptions {
                environment: EnvironmentScope::Initial(env),
                virtual_adapters: Some(adapters),
                ..Default::default()
            },
        )
        .unwrap();
        ui.pump_until_settled().unwrap();
        let mut options = package_fixtures::parts(&ui, "option")
            .filter(|&id| ui.tree.is_painted(id))
            .map(|id| required_bounds(&ui, id))
            .collect::<Vec<_>>();
        assert_eq!(options.len(), 2);
        options.sort_by(|a, b| a.y.total_cmp(&b.y));
        for option in &options {
            assert_eq!(option.height, if coarse { 44. } else { 32. });
        }
        assert!(options[0].y + options[0].height <= options[1].y);
    }
}
