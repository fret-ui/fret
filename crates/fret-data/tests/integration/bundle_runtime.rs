//! End-to-end checks for `@fret(1)` source and ABI v1 mounting.

#![cfg(feature = "source")]
#![forbid(unsafe_code)]

use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package};
use fret_core::{
    ChangeSource, CommitPolicy, EditMode, EditPhase, NodeId, NodeStyle, UiAction, UiTree,
    ValueEdit,
    layout::{
        AxisSizing, ContainerTopology, DisplayMode, LayoutDirection, LayoutPass, Length,
        ViewportMetrics,
    },
    semantics::SemanticsFlags,
};
use fret_data::{
    DataStore, PathPrivacy, UiValue, parse_blueprint,
    patch::mount_blueprint,
    runtime::{BundleMountOptions, FretBundle},
};
use fret_loader::{EntryPortKind, MountProfile};

#[test]
fn reload_disabling_property_capture_keeps_only_the_live_inspection_and_control_values() {
    let source = r#"@fret(1)
export component Main() {
    col {
        frame &plain(opacity: 0.5)
        frame &inspected(opacity: 0.5, bg: #112233)
        frame &control(opacity: 0.5) as export part surface: Skin<Paint>
    }
}
"#;
    let next = source
        .replace("&plain(opacity: 0.5)", "&plain")
        .replace(", bg: #112233", "")
        .replace("opacity: 0.5", "opacity: 0.25");
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with(|options| options.capture_properties = true),
        )
        .unwrap();
    let [plain, inspected, control] =
        ["plain", "inspected", "control"].map(|name| mount.named_node(name).unwrap());
    mount
        .inspect_style(&mut tree, &store, Some(inspected))
        .unwrap();
    assert_eq!(
        mount.active_property(&store, plain, "opacity"),
        Some(&0.5.into())
    );
    assert!(mount.has_active_property(inspected, "bg"));
    assert!(mount.style_trace(&tree, &store, control).is_some());

    mount
        .reload(
            &FretBundle::compile_single_module(&next).unwrap(),
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default(),
        )
        .unwrap();
    assert_eq!(
        ["plain", "inspected", "control"].map(|name| mount.named_node(name).unwrap()),
        [plain, inspected, control]
    );
    assert_eq!(mount.active_property(&store, plain, "opacity"), None);
    assert!(!mount.has_active_property(plain, "opacity"));
    assert!(mount.style_trace(&tree, &store, plain).is_none());
    assert!(mount.has_active_property(control, "opacity"));
    assert_eq!(
        mount.active_property(&store, control, "opacity"),
        Some(&0.25.into())
    );
    assert!(mount.style_trace(&tree, &store, control).is_none());
    let mut trace = mount.style_trace(&tree, &store, inspected).unwrap();
    assert_eq!(
        trace.next().map(|(name, value, ..)| (name, value)),
        Some(("opacity", Some(&0.25.into())))
    );
    assert!(trace.next().is_none());
    assert!(!mount.has_active_property(inspected, "bg"));
}

#[test]
fn reload_refreshes_control_property_eligibility_on_surviving_nodes() {
    let plain = r#"@fret(1)
export component Main() { frame &surface(opacity: 0.25) }
"#;
    let exported = plain.replace(
        "opacity: 0.25)",
        "opacity: 0.75) as export part surface: Skin<Paint>",
    );
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = FretBundle::compile_single_module(plain)
        .unwrap()
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let node = mount.named_node("surface").unwrap();
    assert!(!mount.has_active_property(node, "opacity"));

    for (source, part, opacity) in [(&*exported, Some("surface"), 0.75), (plain, None, 0.25)] {
        mount
            .reload(
                &FretBundle::compile_single_module(source).unwrap(),
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default(),
            )
            .unwrap();
        assert_eq!(mount.named_node("surface"), Some(node));
        assert_eq!(mount.part(node), part);
        assert_eq!(style(&tree, node).opacity, opacity);
        assert_eq!(mount.has_active_property(node, "opacity"), part.is_some());
        assert_eq!(
            mount.active_property(&store, node, "opacity"),
            part.map(|_| UiValue::from(f64::from(opacity))).as_ref()
        );
        assert!(mount.style_trace(&tree, &store, node).is_none());
    }
}

fn app(source: &str) -> FretBundle {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname = 'bundle_app'\nversion = '1.4.2'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    fs.insert_text("src/main.fret", source);
    let output = compile_package(&fs, "", None, &CompileOptions::default());
    let bytes = output
        .fretb
        .unwrap_or_else(|| panic!("{:#?}", output.diagnostics));
    FretBundle::from_fretb(&bytes, &MountProfile::default()).unwrap()
}

fn style(tree: &UiTree, node: NodeId) -> NodeStyle {
    tree.style(node).expect("mounted authored style")
}

fn text(tree: &UiTree, node: NodeId) -> &str {
    tree.text_content(node).expect("mounted text").as_str()
}

#[test]
fn shared_module_imports_compile_to_deterministic_abi_v1_and_mount_from_bytes() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname = 'portable_app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    fs.insert_text(
        "src/main.fret",
        r#"@fret(1)
import "./left.fret" as left
import { Right as Alternate } from "./right.fret"
export component App() { col &content { left::Left(); Alternate() } }
"#,
    );
    fs.insert_text(
        "src/left.fret",
        r#"@fret(1)
import { Caption } from "./caption.fret"
export component Left() { Caption(label: "left") }
"#,
    );
    fs.insert_text(
        "src/right.fret",
        r#"@fret(1)
import "./caption.fret" as ui
export component Right() { ui::Caption(label: "right") }
"#,
    );
    fs.insert_text(
        "src/caption.fret",
        r#"@fret(1)
export component Caption(label: String) { Internal(label: label) }
component Internal(label: String) { text(label) }
"#,
    );
    let compile = || {
        let output = compile_package(&fs, "", None, &CompileOptions::default());
        output
            .fretb
            .unwrap_or_else(|| panic!("{:#?}", output.diagnostics))
    };
    let bytes = compile();
    assert_eq!(bytes, compile());
    assert!(bytes.starts_with(&fret_loader::FRETB_MAGIC));

    let tight = MountProfile::default()
        .with(|profile| profile.max_app_bundle_bytes = u32::try_from(bytes.len() - 1).unwrap());
    assert!(FretBundle::from_fretb(&bytes, &tight).is_err());
    let bundle = FretBundle::from_fretb(&bytes, &MountProfile::default()).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = bundle
        .mount("App", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let content = mount.named_node("content").unwrap();
    let labels: Vec<_> = tree
        .children(content)
        .iter()
        .map(|&node| text(&tree, node))
        .collect();
    assert_eq!(labels, ["left", "right"]);
    let error = bundle
        .mount(
            "Missing",
            &mut tree,
            &mut store,
            BundleMountOptions::default(),
        )
        .unwrap_err();
    assert_eq!(error.diagnostic_code(), "E408");
    let error = bundle
        .mount(
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with(|options| options.host_schema_hash = Some([0; 16])),
        )
        .unwrap_err();
    assert_eq!(error.diagnostic_code(), "E609");
    assert_eq!(tree.children(content).len(), 2);
}

#[test]
fn public_write_binding_routes_a_core_edit_to_the_host_path() {
    let bundle = app(r#"@fret(1)
extern title: String = "editor.title"
export component App() {
    text &editor(value <=> title using .enter)
}
"#);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let path = store.path("editor.title");
    assert!(store.set(path, UiValue::Str("Before".into())));
    let extern_paths = &[path];
    let options = BundleMountOptions::default().with_extern_paths(extern_paths);
    let mount = bundle.mount("App", &mut tree, &mut store, options).unwrap();
    let editor = mount.named_node("editor").unwrap();
    assert_eq!(text(&tree, editor), "Before");
    assert_eq!(
        mount.node_write_binding(editor, "value").unwrap().path(),
        path
    );
    let edit = ValueEdit::new(
        EditMode::Absolute(UiValue::Str("After".into())),
        EditPhase::Commit,
        CommitPolicy::Enter,
        ChangeSource::Programmatic,
    );
    assert!(tree.edit_bound_value(editor, "value", edit));
    assert!(
        matches!(tree.pending_actions(), [UiAction::SetPath { source, path: target, .. }]
        if *source == editor && *target == path)
    );
}

#[test]
fn packaged_catalog_uses_scratch_for_changing_arguments() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        r#"
[package]
name = "bundle_app"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[i18n]
canonical = "locales/en.ftl"
"#,
    );
    fs.insert_text("locales/en.ftl", "counter = Energy reserves: { $count }\n");
    fs.insert_text(
        "src/main.fret",
        r#"@fret(1)
extern readonly energy: Int = "hud.energy"
export component Hud() {
    text &counter(t("counter", args: { count: energy }), w: 180dp, h: 28dp)
}
"#,
    );
    let bundle = FretBundle::compile_package(&fs, "", None, &CompileOptions::default()).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let path = store.path("hud.energy");
    assert!(store.set(path, UiValue::I64(100)));
    let extern_paths = &[path];
    let options = BundleMountOptions::default().with_extern_paths(extern_paths);
    let mut mount = bundle.mount("Hud", &mut tree, &mut store, options).unwrap();
    let counter = mount.named_node("counter").unwrap();
    assert_eq!(text(&tree, counter), "Energy reserves: 100");
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(store.set(path, UiValue::I64(125)));
    let allocations = allocation_counter::measure(|| mount.flush(&mut tree, &mut store).unwrap());
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    assert_eq!(allocations.bytes_total, 0, "{allocations:?}");
    assert_eq!(text(&tree, counter), "Energy reserves: 125");
}

#[test]
fn warmed_registered_control_projection_allocates_zero_bytes_without_diagnostics() {
    let bundle = app(r#"@fret(1)
extern readonly amount: Number = "amount"
export component App() wraps headless::AuditControl {
    frame &control(w: 80dp, h: 20dp, opacity: amount, a11y_label: "Audited control")
}
"#);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let amount = store.path("amount");
    assert!(store.set(amount, 0.5.into()));
    let tags = [fret_data::patch::CustomTagSpec::new("audit_control", &[])];
    let mut mount = bundle
        .mount(
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[amount])
                .with_tags(&tags),
        )
        .unwrap();
    let control = mount.named_node("control").unwrap();
    assert_eq!(mount.tag(control), Some("audit_control"));
    mount.flush(&mut tree, &mut store).unwrap();
    for opacity in [0.625, 0.75, 0.875, 0.5] {
        assert!(store.set(amount, opacity.into()));
        let measured = allocation_counter::measure(|| mount.flush(&mut tree, &mut store).unwrap());
        assert_eq!(measured.count_total, 0, "{measured:?}");
        assert_eq!(measured.bytes_total, 0, "{measured:?}");
        assert_eq!(
            mount.active_property(&store, control, "opacity"),
            Some(&opacity.into())
        );
        assert!(mount.style_trace(&tree, &store, control).is_none());
    }
}

#[test]
fn app_host_bus_and_hud_formatting_are_live_and_warmed() {
    let bundle = app(r#"@fret(1)
extern readonly energy: Number = "hud.energy"
extern gain: Number = "hud.gain"
action acknowledge() = "hud.acknowledge"
export component Wrapped(...root: Props<Layout>) wraps headless::TextInput {
    row &host(...root, w: 100dp)
}
export component Hud() {
    event confirmed()
    out total: Number = energy * gain
    col(w: 320dp) {
        @material("glass", params: { radius: 12dp })
        text &counter(f"Energy {energy * gain:.2}", w: 180dp, h: 28dp)
        Wrapped()
    }
}
"#);
    let bus = bundle.host_bus().unwrap();
    let bus_externs: Vec<_> = (0..bus.header.extern_count as usize)
        .map(|i| bus.extern_slot(i).unwrap())
        .collect();
    assert_eq!(bus_externs.len(), 2);
    assert_eq!(bus.header.action_count, 1);
    assert_eq!(bus.header.control_wrap_count, 1);
    assert_eq!(bus.header.material_count, 1);
    assert!(bus.control_wrap(0).is_some());
    assert!(bus.material(0).is_some());

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let energy = store.path("hud.energy");
    let gain = store.path("hud.gain");
    assert!(store.set(energy, UiValue::F64(27.5)));
    assert!(store.set(gain, UiValue::F64(1.25)));
    let mut mounted = bundle
        .mount(
            "Hud",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[energy, gain])
                .with_actions(&["hud.acknowledge"]),
        )
        .unwrap();
    assert_eq!(mounted.extern_path(0), Some(energy));
    assert_eq!(mounted.writeback_channel(0), None);
    assert_eq!(mounted.writeback_channel(1), Some(gain));
    assert!(mounted.action(0).is_some());
    assert!(
        mounted
            .entry_ports()
            .iter()
            .any(|port| port.port_kind() == EntryPortKind::Event)
    );
    assert!(
        mounted
            .entry_ports()
            .iter()
            .any(|port| port.port_kind() == EntryPortKind::Out)
    );
    let total = mounted
        .entry_ports()
        .iter()
        .find(|port| port.port_kind() == EntryPortKind::Out)
        .unwrap()
        .port_id();
    let counter = mounted.named_node("counter").unwrap();
    assert_eq!(text(&tree, counter), "Energy 34.38");
    assert_eq!(mounted.output(total), Some(&UiValue::F64(34.375)));

    for energy_value in [36.0, 45.0, 36.0] {
        assert!(store.set(energy, UiValue::F64(energy_value)));
        mounted.flush(&mut tree, &mut store).unwrap();
    }
    assert!(store.set(energy, UiValue::F64(48.0)));
    let allocations = allocation_counter::measure(|| mounted.flush(&mut tree, &mut store).unwrap());
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    assert_eq!(allocations.bytes_total, 0, "{allocations:?}");
    assert_eq!(text(&tree, counter), "Energy 60.00");
    assert_eq!(mounted.output(total), Some(&UiValue::F64(60.0)));
}

#[test]
fn studio_blueprint_projects_layout_skin_theme_container_and_portal() {
    let source = r##"@fret(1)
tokens Studio as st {
    panel: Color = #203040
    space: Length = 4dp
}
theme night_palette for Studio {
    panel = #101820
}
skin Panel {
    opacity: 0.9
}
keyframes show_tip { from { opacity: 0.0 } to { opacity: 1.0 } }
export component StudioWorkbench() {
    stack &surface(w: 640dp, h: 480dp, direction: .rtl) @portal_host(space: .local, clip: .panel, modal: .local) {
        col &inspector(w: 340dp, h: 340dp, split_scope: { ratio: ratio(0.5), min: 96dp, max: 220dp }) @theme(apply: night_palette) @container(axis: .inline) {
            when (container.w > 320dp) { gap: 10dp }
            row &row(w: .fill, h: 36dp, gap: $st.space) {
                frame &lead(w: .split_lead, h: .fill, bg: $st.panel, skin: Panel) {
                    text("Material")
                }
                text &target("Value", w: .fill)
            }
            flow &flow(dir: .row, w: .fill, h: .fit) {
                text("Alpha")
                text("Beta")
            }
            grid &grid(w: .fill, h: .fit, cols: [1fr, 2fr]) {
                frame &cell(w: 24px, aspect_ratio: 2.0)
            }
            frame &tooltip(w: 80dp, h: 20dp) @portal(to: &surface) @anchor_to(&target, placement: .bottom_end, collision: .flip_shift)
                @animation(frames: show_tip, track: "show_tip", duration: 200ms, curve: .linear, phase: .enter) {
                text("Detail")
            }
        }
    }
}
"##;
    let blueprint = parse_blueprint(source).unwrap_or_else(|error| panic!("{error:#?}"));
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mounted =
        mount_blueprint(&mut tree, &mut store, blueprint, "StudioWorkbench", None).unwrap();
    let named = |name| {
        mounted
            .named_node(name)
            .unwrap_or_else(|| panic!("missing {name}"))
    };
    for (name, topology) in [
        ("surface", ContainerTopology::Stack),
        ("inspector", ContainerTopology::Col),
        ("row", ContainerTopology::Row),
        ("flow", ContainerTopology::Flow),
        ("grid", ContainerTopology::Grid),
        ("lead", ContainerTopology::Frame),
    ] {
        assert_eq!(style(&tree, named(name)).topology, Some(topology));
    }
    assert_eq!(
        style(&tree, named("surface")).direction,
        LayoutDirection::Rtl
    );
    assert_eq!(style(&tree, named("lead")).w, Some(AxisSizing::SplitLead));
    assert_eq!(style(&tree, named("lead")).opacity, 0.9);
    assert_eq!(style(&tree, named("row")).gap, Length::Px(4.0));
    assert_eq!(style(&tree, named("grid")).grid_template_columns.len(), 2);
    assert!(tree.node_theme_scope(named("inspector")).is_some());
    assert_eq!(
        tree.portal_host(named("tooltip")).unwrap().panel(),
        named("surface")
    );

    let _ = tree.tick_animations(0.2);
    tree.layout(LayoutPass::new(ViewportMetrics::new([640.0, 480.0])));
    assert_eq!(tree.container_query_matches(named("inspector")), Some(1));
    assert_eq!(tree.bounds(named("lead")).unwrap().width, 170.0);
    let target = tree.bounds(named("target")).unwrap();
    let tooltip = tree.bounds(named("tooltip")).unwrap();
    assert_eq!(tooltip.y, target.y + target.height);
    assert_eq!(style(&tree, named("tooltip")).opacity, 0.0);
    assert!(tree.tick_animations(0.1));
    assert_eq!(style(&tree, named("tooltip")).opacity, 0.5);
}

#[test]
fn theme_conditions_switch_without_instantiating_hidden_branches() {
    let bundle = app(r##"@fret(1)
extern readonly night: Bool = "night"
tokens Palette { accent: Color = #ff0000 }
theme night_palette for Palette { accent = #0000ff }
export component App() {
    col &scope(w: 120dp) @theme(apply: night ? night_palette : Palette) {
        frame &body_panel(w: .fill, h: 28dp, bg: $Palette.accent) {
            when (night) { opacity: 0.75 }
        }
        if night { text &status("Night", w: 60dp, h: 20dp) }
    }
}
"##);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let night = store.path("night");
    assert!(store.set(night, UiValue::Bool(false)));
    let mut mounted = bundle
        .mount(
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[night]),
        )
        .unwrap();
    let scope = mounted.named_node("scope").unwrap();
    let fill = mounted.named_node("body_panel").unwrap();
    let context = tree.node_theme_context(scope);
    let base = style(&tree, fill).background;
    assert!(mounted.named_node("status").is_none());
    assert_eq!(tree.children(scope), &[fill]);
    assert!(store.set(night, UiValue::Bool(true)));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_ne!(tree.node_theme_context(scope), context);
    assert_ne!(style(&tree, fill).background, base);
    assert_eq!(style(&tree, fill).opacity, 0.75);
    let status = mounted.named_node("status").unwrap();
    assert_eq!(style(&tree, status).display_mode, DisplayMode::Auto);
    assert!(store.set(night, UiValue::Bool(false)));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(scope), &[fill]);
    assert!(tree.kind(status).is_none());
}

#[test]
fn motion_directives_sample_on_host_ticks_and_survive_unchanged_flushes() {
    let bundle = app(r#"@fret(1)
extern readonly alpha: Number = "alpha"
skin Fade {
    @transition(prop: .opacity, duration: 200ms, curve: .linear)
}
keyframes enter { from { opacity: 0.0 } to { opacity: 1.0 } }
export component App() {
    col {
        row &changing(w: 40px, h: 20px, opacity: alpha, skin: Fade)
        row &entering(w: 40px, h: 20px)
            @animation(frames: enter, track: "enter", duration: 160ms, delay: 40ms, curve: .linear, phase: .enter)
    }
}
"#);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let alpha = store.path("alpha");
    assert!(store.set(alpha, UiValue::F64(1.0)));
    let mut mount = bundle
        .mount(
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[alpha]),
        )
        .unwrap();
    let changing = mount.named_node("changing").unwrap();
    let entering = mount.named_node("entering").unwrap();
    assert_eq!(style(&tree, changing).opacity, 1.0);
    assert_eq!(style(&tree, entering).opacity, 0.0);
    assert!(tree.tick_animations(0.02));
    assert_eq!(style(&tree, entering).opacity, 0.0);

    assert!(store.set(alpha, UiValue::F64(0.25)));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.tick_animations(0.1));
    assert!((style(&tree, changing).opacity - 0.625).abs() < 1e-6);
    assert!((style(&tree, entering).opacity - 0.5).abs() < 1e-6);
    let allocations = allocation_counter::measure(|| mount.flush(&mut tree, &mut store).unwrap());
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    assert!((style(&tree, changing).opacity - 0.625).abs() < 1e-6);
    assert!(tree.tick_animations(0.05));
    assert!((style(&tree, entering).opacity - 0.8125).abs() < 1e-6);
    assert!(tree.tick_animations(0.1));
    assert_eq!(style(&tree, changing).opacity, 0.25);
    assert_eq!(style(&tree, entering).opacity, 1.0);
}

#[test]
fn motion_curves_and_implicit_keyframe_endpoints_use_authored_styles() {
    let bundle = app(r#"@fret(1)
keyframes appear { to { opacity: 1.0 } }
keyframes restore { from { opacity: 0.0 } }
export component App() {
    col {
        row &rise(opacity: 0.4)
            @animation(frames: appear, track: "rise", duration: 200ms, curve: .linear)
        row &returning(opacity: 0.8)
            @animation(frames: restore, track: "restore", duration: 200ms, curve: .cubic_bezier(0.0, 0.0, 1.0, 1.0))
    }
}
"#);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = bundle
        .mount("App", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let rise = mount.named_node("rise").unwrap();
    let returning = mount.named_node("returning").unwrap();
    assert_eq!(style(&tree, rise).opacity, 0.4);
    assert_eq!(style(&tree, returning).opacity, 0.0);
    assert!(tree.tick_animations(0.1));
    assert!((style(&tree, rise).opacity - 0.7).abs() < 2e-5);
    assert!((style(&tree, returning).opacity - 0.4).abs() < 2e-5);
    let allocations = allocation_counter::measure(|| mount.flush(&mut tree, &mut store).unwrap());
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    assert!((style(&tree, returning).opacity - 0.4).abs() < 2e-5);
}

#[test]
fn restart_and_reduced_motion_deliver_a_terminal_action_once() {
    let bundle = app(r#"@fret(1)
extern readonly serial: Int = "serial"
action completed() = "completed"
keyframes pulse {
    from { opacity: 0.0 }
    to { opacity: 1.0; emit completed() }
}
keyframes fade { from { opacity: 0.0 } to { opacity: 1.0 } }
export component App() {
    col {
        row &pulse_target
            @animation(frames: pulse, track: "pulse", duration: 200ms, curve: .linear, restart: serial)
        row &essential
            @animation(frames: fade, track: "fade", duration: 200ms, curve: .linear, reduced_motion: .keep)
    }
}
"#);
    let mut tree = UiTree::new();
    tree.set_reduced_motion(true);
    let mut store = DataStore::new();
    let serial = store.path("serial");
    assert!(store.set(serial, UiValue::I64(0)));
    let mut mount = bundle
        .mount(
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[serial])
                .with_actions(&["completed"]),
        )
        .unwrap();
    let pulse = mount.named_node("pulse_target").unwrap();
    let essential = mount.named_node("essential").unwrap();
    let completed = mount.action(0).unwrap();
    assert!(tree.pending_actions().is_empty());
    assert_eq!(style(&tree, essential).opacity, 0.0);
    assert!(store.set(serial, UiValue::I64(1)));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(style(&tree, pulse).opacity, 1.0);
    assert!(
        matches!(tree.pending_actions(), [UiAction::Trigger { source, action, payload: None, .. }]
        if *source == pulse && *action == completed)
    );
    drop(tree.drain_actions());
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.tick_animations(0.1));
    assert!(tree.pending_actions().is_empty());
    assert_eq!(style(&tree, essential).opacity, 0.5);
}

#[test]
fn reload_carries_live_motion_and_starts_new_entrances() {
    let initial = app(r#"@fret(1)
keyframes fade { from { opacity: 0.0 } to { opacity: 1.0 } }
export component App() {
    col {
        row &kept @animation(frames: fade, track: "fade", duration: 200ms, curve: .linear)
        row &changed @animation(frames: fade, track: "fade", duration: 200ms, curve: .linear)
    }
}
"#);
    let update = app(r#"@fret(1)
keyframes fade { from { opacity: 0.0 } to { opacity: 1.0 } }
export component App() {
    col {
        row &kept @animation(frames: fade, track: "fade", duration: 200ms, curve: .linear)
        row &changed(opacity: 0.75)
        row &added @animation(frames: fade, track: "fade", duration: 200ms, curve: .linear, phase: .enter)
    }
}
"#);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let options = BundleMountOptions::default();
    let mut mount = initial
        .mount("App", &mut tree, &mut store, options)
        .unwrap();
    let kept = mount.named_node("kept").unwrap();
    let changed = mount.named_node("changed").unwrap();
    assert!(tree.tick_animations(0.05));
    assert_eq!(style(&tree, kept).opacity, 0.25);
    assert_eq!(style(&tree, changed).opacity, 0.25);

    mount
        .reload(&update, "App", &mut tree, &mut store, options)
        .unwrap();
    let added = mount.named_node("added").unwrap();
    assert_eq!(mount.named_node("kept"), Some(kept));
    assert_eq!(mount.named_node("changed"), Some(changed));
    assert_eq!(style(&tree, added).opacity, 0.0);
    assert_eq!(style(&tree, kept).opacity, 0.25);
    assert_eq!(style(&tree, changed).opacity, 0.75);
    assert!(tree.tick_animations(0.05));
    assert_eq!(style(&tree, kept).opacity, 0.5);
    assert_eq!(style(&tree, added).opacity, 0.25);
    assert_eq!(style(&tree, changed).opacity, 0.75);
}

#[test]
fn reload_applies_current_action_grants_to_keyframe_markers() {
    let bundle = app(r#"@fret(1)
action completed() = "completed"
keyframes fade {
    from { opacity: 0.0 }
    to { opacity: 1.0; emit completed() }
}
export component App() {
    row &panel @animation(frames: fade, track: "fade", duration: 200ms, curve: .linear)
}
"#);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = bundle
        .mount(
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_actions(&["completed"]),
        )
        .unwrap();
    let panel = mount.named_node("panel").unwrap();
    assert!(mount.action(0).is_some());
    assert!(tree.tick_animations(0.05));

    mount
        .reload(
            &bundle,
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default(),
        )
        .unwrap();
    assert_eq!(mount.named_node("panel"), Some(panel));
    assert_eq!(mount.action(0), None);
    assert!(tree.tick_animations(0.25));
    assert_eq!(style(&tree, panel).opacity, 1.0);
    assert!(tree.pending_actions().is_empty());
}

#[test]
fn phase_exit_preserves_last_frame_until_host_ticks_settle_it() {
    let bundle = app(r#"@fret(1)
extern readonly shown: Bool = "shown"
extern readonly title: String = "title"
keyframes leave { from { opacity: 1.0 } to { opacity: 0.0 } }
export component App() {
    col(w: 120px, h: 60px) {
        if shown {
            frame &panel(w: 100px, h: 20px)
                @animation(frames: leave, track: "leave", duration: 200ms, curve: .linear, phase: .exit) {
                text &label(title)
            }
        }
    }
}
"#);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let shown = store.path("shown");
    let title = store.path("title");
    assert!(store.set(shown, UiValue::Bool(true)));
    assert!(store.set(title, UiValue::Str("Before".into())));
    let mut mount = bundle
        .mount(
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[shown, title]),
        )
        .unwrap();
    let panel = mount.named_node("panel").unwrap();
    let label = mount.named_node("label").unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 60.0])));
    let bounds = tree.bounds(panel).unwrap();

    assert!(store.set(shown, UiValue::Bool(false)));
    assert!(store.set(title, UiValue::Str("After".into())));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.is_exiting_snapshot(panel));
    assert!(mount.named_node("panel").is_none());
    assert_eq!(tree.exit_snapshot_bounds(panel), Some(bounds));
    assert_eq!(text(&tree, label), "Before");
    assert!(tree.tick_animations(0.1));
    assert!((style(&tree, panel).opacity - 0.5).abs() < 1e-6);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(text(&tree, label), "Before");
    assert!(tree.tick_animations(0.11));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.kind(panel).is_none());

    assert!(store.set(shown, UiValue::Bool(true)));
    mount.flush(&mut tree, &mut store).unwrap();
    let next = mount.named_node("panel").unwrap();
    assert_ne!(next, panel);
    let label = mount.named_node("label").unwrap();
    assert_eq!(style(&tree, next).display_mode, DisplayMode::Auto);
    assert_eq!(style(&tree, next).opacity, 1.0);
    assert_eq!(text(&tree, label), "After");
}

#[test]
fn reload_reconciles_handles_and_migrates_compatible_state() {
    let original = app(r#"@fret(1)
export component App() {
    state count: Int = 7
    col &panel {
        text &counter(f"{count}")
        text &removed("old")
    }
}
"#);
    let update = app(r#"@fret(1)
export component App() {
    state count: Int = 99
    row &panel {
        text &added("new")
        text &counter(f"Count {count}")
    }
}
"#);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = original
        .mount("App", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let root = mount.root();
    let counter = mount.named_node("counter").unwrap();
    let removed = mount.named_node("removed").unwrap();
    assert_eq!(text(&tree, counter), "7");

    mount
        .reload(
            &update,
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default(),
        )
        .unwrap();
    assert_eq!(mount.root(), root);
    assert_eq!(mount.named_node("counter"), Some(counter));
    assert_eq!(text(&tree, counter), "Count 7");
    assert!(tree.kind(removed).is_none());
    assert!(mount.named_node("added").is_some());
    assert!(
        mount
            .reload(
                &original,
                "Unknown",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
            )
            .is_err()
    );
    assert_eq!(text(&tree, counter), "Count 7");
}

#[test]
fn reload_reserves_theme_scopes_before_changing_the_live_tree() {
    use fret_core::{NodeKind, runtime::ThemeContextId};

    let prelude =
        "@fret(1)\ntokens Palette { ink: Color = #fff }\ntheme dark for Palette { ink = #000 }";
    let old = app(&format!(
        "{prelude}\nexport component App() {{ col &panel @theme(apply: dark) {{ text &caption(\"old\") }} }}"
    ));
    let replacement = app(&format!(
        "{prelude}\nexport component App() {{ row &panel @theme(apply: dark) {{ text &caption(\"new\") }} }}"
    ));
    let oversized = app(&format!(
        "{prelude}\naction changed() = \"reload.changed\"\nexport component App() {{\n\
         row &panel @theme(apply: dark) {{ text &caption(\"oversized\") }}\n\
         row &extra @theme(apply: dark) {{ on press => emit changed() }}\n}}"
    ));
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = old
        .mount("App", &mut tree, &mut store, Default::default())
        .unwrap();
    let root = mount.root();
    let panel = mount.named_node("panel").unwrap();
    let caption = mount.named_node("caption").unwrap();
    let scope = tree.node_theme_scope(panel).unwrap();
    let host_attachment = tree
        .spawn_child(caption, NodeKind::Box, NodeStyle::default())
        .unwrap();
    for _ in 0..u16::MAX {
        let node = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.mount_theme_scope(node, ThemeContextId(0), [0; 4])
            .unwrap();
    }
    let nodes = tree.len();
    let actions = store.action_interner().checkpoint();
    let error = mount
        .reload(&oversized, "App", &mut tree, &mut store, Default::default())
        .unwrap_err();
    assert_eq!(error.diagnostic_code(), "W603");
    assert_eq!(store.action_interner().checkpoint(), actions);
    assert_eq!(tree.len(), nodes);
    assert_eq!(tree.children(root), [panel]);
    assert_eq!(tree.children(panel), [caption]);
    assert_eq!(tree.children(caption), [host_attachment]);
    assert_eq!(tree.node_theme_scope(caption), Some(scope));
    assert_eq!(mount.named_node("panel"), Some(panel));
    assert_eq!(text(&tree, caption), "old");

    mount
        .reload(
            &replacement,
            "App",
            &mut tree,
            &mut store,
            Default::default(),
        )
        .unwrap();
    let next = mount.named_node("panel").unwrap();
    assert!(tree.kind(panel).is_none());
    assert_eq!(mount.named_node("caption"), Some(caption));
    assert_eq!(tree.children(root), [next]);
    assert_eq!(tree.children(next), [caption]);
    assert_eq!(tree.children(caption), [host_attachment]);
    assert_eq!(tree.node_theme_scope(caption), Some(scope));
    assert_eq!(text(&tree, caption), "new");
    assert_eq!(tree.len(), nodes);
}

#[test]
fn secret_editor_isolates_host_privacy_and_rejects_invalid_precision() {
    let bundle = app(r#"@fret(1)
extern readonly callsign: String = "hud.callsign"
extern passcode: String = "hud.passcode"
export component Hud() {
    col {
        text &name(callsign, w: 160dp, h: 20dp)
        text_input &vault(value <=> passcode, secret: true, w: 160dp, h: 32dp)
        text &leak(passcode, w: 160dp, h: 20dp)
    }
}
"#);
    let bus = bundle.host_bus().unwrap();
    assert_eq!(
        bus.extern_slot(0).unwrap().flags(),
        fret_loader::EXTERN_FLAG_READONLY
    );
    assert_eq!(bus.extern_slot(1).unwrap().flags(), 0);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let callsign = store.path("hud.callsign");
    let passcode = store.path("hud.passcode");
    assert!(store.set(callsign, UiValue::from("Vega")));
    assert!(store.set(passcode, UiValue::from("not-a-public-callsign")));
    assert!(store.set_privacy(passcode, PathPrivacy::Secret));
    let mounted = bundle
        .mount(
            "Hud",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[callsign, passcode]),
        )
        .unwrap();
    assert_eq!(text(&tree, mounted.named_node("name").unwrap()), "Vega");
    let vault = mounted.named_node("vault").unwrap();
    assert!(tree.semantic_flags(vault).contains(SemanticsFlags::SECRET));
    assert_eq!(
        tree.text_edit(vault).unwrap().draft(),
        "not-a-public-callsign"
    );
    let leak = mounted.named_node("leak").unwrap();
    assert_eq!(text(&tree, leak), "");
    assert_eq!(mounted.writeback_channel(0), None);
    assert!(store.public_value(passcode).is_none());
    assert!(!format!("{mounted:?}").contains("not-a-public-callsign"));

    let bad_precision = r#"@fret(1)
export component App() { text(f"{true:.2}") }
"#;
    assert_eq!(
        FretBundle::compile_single_module(bad_precision)
            .unwrap_err()
            .diagnostic_code(),
        "E210"
    );
}

mod mod_mount_tests {
    use fret_compiler::{CompileOptions, MemoryPackageFs};
    use fret_core::{
        ModFrameUsage, ModRuntimeId, UiTree,
        runtime::{ModRuntimeState, ModRuntimeUsage},
    };
    use fret_data::{
        DataStore,
        runtime::{BundleError, BundleMountOptions, FretBundle, ModArchive, MountedBundle},
    };
    use fret_loader::{
        DOMAIN_CONTENT, DOMAIN_FRETPAK, FRETB_DIGEST_OFFSET, FRETB_HEADER_LEN, FRETPAK_ENTRY_LEN,
        FRETPAK_HEADER_LEN, LoadError, MountProfile, SafeBytes, SectionKind, blake3_128,
        blake3_128_domain,
    };

    const BAD_FIXTURE: LoadError = LoadError::InvalidHeaderOrDigest;
    const MOD_HOST: &str = r##"@fret(1)
export enum Tone { Calm, Urgent }
export tokens ModPalette {
    accent: Color = #fff
    space: Length = 8dp
    tone: Tone = .Urgent
}
export component ModHost() {
    col {
        row &card(bg: #000, opacity: 0.875) as export part card: Skin<Paint, Motion>
        row &badge(opacity: 0.875) as export part badge: Skin<Paint, Typography>
    }
}
"##;
    const MOD_PRIOR: &str = "@mod override ModHost { part card { opacity: 0.75 } }";
    const MOD_TWO_PARTS: &str = r#"
@mod override ModHost {
    part card { opacity: 0.5 }
    part badge { opacity: 0.25 }
}
"#;

    fn mod_host_fs(source: &str) -> MemoryPackageFs {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "host/fret.toml",
            "[package]\nname = 'mod_host'\nversion = '1.4.2'\nrole = 'app'\nentry = 'src/main.fret'\n[exports]\n'.' = 'src/main.fret'\n",
        );
        fs.insert_text("host/src/main.fret", source);
        fs
    }

    fn mod_pack(source: &str, image: Option<(u32, u32)>) -> Result<Vec<u8>, BundleError> {
        mod_pack_for(MOD_HOST, source, image)
    }

    fn mod_pack_for(
        host: &str,
        source: &str,
        image: Option<(u32, u32)>,
    ) -> Result<Vec<u8>, BundleError> {
        let mut fs = mod_host_fs(host);
        fs.insert_text("fret.toml", "[workspace]\nmembers = ['host', 'patch']\n");
        let mut manifest = String::from(
            "[package]\nname = 'mod_patch'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/main.fret'\n[mod]\ntarget = 'mod_host'\ntarget_version = '>=1.0, <2.0'\n",
        );
        if let Some((width, height)) = image {
            manifest.push_str("[assets]\ninclude = ['assets/card.png']\n");
            // The resource probe stops at IHDR dimensions, before texture decoding.
            let mut header = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            header.extend_from_slice(&width.to_be_bytes());
            header.extend_from_slice(&height.to_be_bytes());
            fs.insert_bytes("patch/assets/card.png", header);
        }
        fs.insert_text("patch/fret.toml", manifest);
        fs.insert_text("patch/src/main.fret", format!("@fret(1)\n{source}"));
        let output = fret_compiler::compile_package(
            &fs,
            "patch",
            None,
            &CompileOptions::default().with_pack_mod(true),
        );
        output
            .fretpak
            .ok_or(BundleError::Compile(output.diagnostics))
    }

    fn mod_archive(source: &str, profile: &MountProfile) -> Result<ModArchive, BundleError> {
        ModArchive::from_fretpak(&mod_pack(source, None)?, profile)
    }

    #[test]
    fn mod_lookup_reads_exported_table_and_wakes_on_insert() -> Result<(), BundleError> {
        let host = MOD_HOST.replace(
            "export enum Tone",
            r#"export extern readonly public_table: KeyedTable<RowKey, Number> = "levels"
export enum Tone"#,
        );
        let source = r#"import { public_table } from "mod_host"
@mod override ModHost { part card { opacity: lookup(public_table, 7) ?? 0.75 } }"#;
        let profile = MountProfile::default();
        let archive = ModArchive::from_fretpak(&mod_pack_for(&host, source, None)?, &profile)?;
        let bundle = FretBundle::compile_package(
            &mod_host_fs(&host),
            "host",
            None,
            &CompileOptions::default(),
        )?;
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let path = store.path("levels");
        let table = store.create_keyed_table();
        store.set_keyed_table(path, table).unwrap();
        let mut mount = bundle.mount(
            "ModHost",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with(|o| o.package = Some("mod_host"))
                .with_schema_names(&["ModPalette"])
                .with_extern_paths(&[path]),
        )?;
        mount.mount_mod(&archive, &mut tree, &mut store)?;
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.75);
        store
            .upsert_keyed_entry(
                table,
                fret_data::ValueKey::U64(7),
                fret_data::UiValue::F64(0.25),
            )
            .unwrap();
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.25);
        Ok(())
    }

    #[test]
    fn mod_lookup_translates_host_record_fields() -> Result<(), BundleError> {
        use fret_data::UiValue;
        let host = MOD_HOST.replace(
            "export enum Tone",
            r#"struct Padding { ignored: Int }
extern readonly earlier: Padding? = "earlier"
export struct Reading { amount: Number }
export extern readonly public_table: KeyedTable<RowKey, Reading> = "levels"
export enum Tone"#,
        );
        let source = r#"import { public_table } from "mod_host"
@mod override ModHost { part card { opacity: lookup(public_table, 7)?.amount ?? 0.75 } }"#;
        let profile = MountProfile::default();
        let archive = ModArchive::from_fretpak(&mod_pack_for(&host, source, None)?, &profile)?;
        let bundle = FretBundle::compile_package(
            &mod_host_fs(&host),
            "host",
            None,
            &CompileOptions::default(),
        )?;
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let reading_id = |image: &FretBundle| {
            let table = (fret_loader::FIRST_NOMINAL_TYPE_ID..fret_loader::NULLABLE_TYPE_BIT)
                .find(|&ty| {
                    image.nominal_kind(ty) == Some(fret_loader::NominalTypeKind::KeyedTable)
                })
                .unwrap();
            image.child_type(table, 1).unwrap()
        };
        assert_ne!(reading_id(&bundle), reading_id(archive.bundle()));
        let earlier = store.path("earlier");
        let _ = store.set(earlier, UiValue::Null);
        let path = store.path("levels");
        let table = store.create_keyed_table();
        store.set_keyed_table(path, table).unwrap();
        let mut mount = bundle.mount(
            "ModHost",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with(|o| o.package = Some("mod_host"))
                .with_schema_names(&["ModPalette"])
                .with_record_fields(&[(reading_id(&bundle), &["amount"])])
                .with_extern_paths(&[earlier, path]),
        )?;
        mount.mount_mod(&archive, &mut tree, &mut store)?;
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.75);
        store
            .upsert_keyed_entry(
                table,
                fret_data::ValueKey::U64(7),
                UiValue::Object(
                    std::collections::BTreeMap::from([("amount".into(), UiValue::F64(0.25))])
                        .into(),
                ),
            )
            .unwrap();
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.25);
        Ok(())
    }

    #[test]
    fn mod_allowlist_and_pseudo_guards_project_per_part() -> Result<(), BundleError> {
        let profile = MountProfile::default();
        let archive = mod_archive(
            r##"
@mod override ModHost {
    part card {
        pixel_snap: true
        border_top_color: #f00
        when .hover && !.disabled {
            pixel_snap: false
            border_top_color: #0f0
        }
    }
    part badge { pixel_snap: false }
}
"##,
            &profile,
        )?;
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = mod_mount_host(MOD_HOST, &mut tree, &mut store, profile)?;
        let card = mount.named_node("card").ok_or(BAD_FIXTURE)?;
        let badge = mount.named_node("badge").ok_or(BAD_FIXTURE)?;
        mount.mount_mod(&archive, &mut tree, &mut store)?;

        use fret_core::PseudoState as P;
        for (hover, disabled, snap, color) in [
            (false, false, true, "#f00"),
            (true, false, false, "#0f0"),
            (true, true, true, "#f00"),
        ] {
            tree.set_pseudo_state(card, P::HOVERED, hover);
            tree.set_pseudo_state(card, P::DISABLED, disabled);
            mount.flush(&mut tree, &mut store)?;
            let style = tree.style(card).ok_or(BAD_FIXTURE)?;
            assert_eq!(style.pixel_snap, Some(snap));
            assert_eq!(
                style.border_color_overrides[2],
                fret_render::Color::from_hex(color)
            );
            assert_eq!(
                tree.style(badge).ok_or(BAD_FIXTURE)?.pixel_snap,
                Some(false)
            );
        }
        Ok(())
    }

    #[test]
    fn surface_reduced_motion_finishes_a_constant_mod_transition() -> Result<(), BundleError> {
        use fret_core::{PseudoState, layout::ViewportMetrics};
        use fret_data::SurfaceEnvironment;

        let profile = MountProfile::default();
        let archive = mod_archive(
            r#"
@mod override ModHost {
    part card {
        @transition(prop: .opacity, duration: 200ms, curve: .linear)
        when .hover { opacity: 0.25 }
    }
}
"#,
            &profile,
        )?;
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = mod_mount_host(MOD_HOST, &mut tree, &mut store, profile)?;
        let card = mount.named_node("card").ok_or(BAD_FIXTURE)?;
        let mut environment =
            SurfaceEnvironment::new(ViewportMetrics::new([400.0, 300.0]), 1.0, 1.0);
        environment.reduced_motion = Some(false);
        store.set_surface_environment(&tree, mount.root(), environment);
        mount.mount_mod(&archive, &mut tree, &mut store)?;
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.875);
        tree.set_pseudo_state(card, PseudoState::HOVERED, true);
        mount.flush(&mut tree, &mut store)?;
        assert!(tree.tick_animations(0.1));
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.5625);

        environment.reduced_motion = Some(true);
        store.set_surface_environment(&tree, mount.root(), environment);
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(mount.last_flush_node_count(), 1);
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.25);
        assert!(!tree.has_active_animations());
        Ok(())
    }

    #[test]
    fn mod_styles_forwarded_exports_on_each_retained_key() -> Result<(), BundleError> {
        let host = r#"@fret(1)
component Items() {
    col {
        for name in ["first", "second"] key name {
            row(key: name) as export part item: Skin<Paint>
        }
    }

}
export component ModHost() { Items() { export part card = item } }
"#;
        let profile = MountProfile::default();
        let archive = ModArchive::from_fretpak(&mod_pack_for(host, MOD_PRIOR, None)?, &profile)?;
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut mount = mod_mount_host(host, &mut tree, &mut store, profile)?;
        let admitted = mount.mount_mod(&archive, &mut tree, &mut store)?;
        assert_eq!(admitted.stale_parts(), 0);
        mount.flush(&mut tree, &mut store)?;
        for key in ["first", "second"] {
            let node = tree.find_by_key(mount.root(), key).ok_or(BAD_FIXTURE)?;
            assert_eq!(tree.style(node).ok_or(BAD_FIXTURE)?.opacity, 0.75);
        }
        Ok(())
    }

    #[test]
    fn mod_reexports_keep_same_named_dependency_parts_distinct() {
        let mut fs = mod_host_fs(
            "@fret(1)\nexport { Card as InventoryCard } from \"inventory\"\nexport { Card as ShopCard } from \"shop\"\nexport component Main() { col { InventoryCard(); ShopCard() } }\n",
        );
        fs.insert_text("fret.toml", "[workspace]\nmembers = ['host', 'patch']\n");
        fs.insert_text("host/fret.toml", "[package]\nname = 'mod_host'\nversion = '1.4.2'\nrole = 'app'\nentry = 'src/main.fret'\n[exports]\n'.' = 'src/main.fret'\n[dependencies]\ninventory = { path = '../inventory' }\nshop = { path = '../shop' }\n");
        fs.insert_text("patch/fret.toml", "[package]\nname = 'mod_patch'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/main.fret'\n[mod]\ntarget = 'mod_host'\ntarget_version = '>=1.0, <2.0'\n");
        for (package, caps) in [("inventory", "Paint"), ("shop", "Paint, Transform")] {
            fs.insert_text(format!("{package}/fret.toml"), format!("[package]\nname = '{package}'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/card.fret'\n"));
            fs.insert_text(format!("{package}/src/card.fret"), format!("@fret(1)\nexport component Card() {{ row(key: \"{package}\", opacity: 0.875) as export part surface: Skin<{caps}> }}\n"));
        }
        let options = CompileOptions::default();
        let host = FretBundle::compile_package(&fs, "host", None, &options).unwrap();
        for (shop_override, shop_opacity) in [
            ("", 0.875),
            (
                "@mod override ShopCard { part surface { opacity: 0.5; scale: 1.25 } }",
                0.5,
            ),
        ] {
            fs.insert_text("patch/src/main.fret", format!("@fret(1)\nimport {{ InventoryCard as Local }} from \"mod_host\"\n@mod override Local {{ part surface {{ opacity: 0.25 }} }}\n{shop_override}\n"));
            let output = fret_compiler::compile_package(&fs, "patch", None, &options);
            let bytes = output
                .fretpak
                .unwrap_or_else(|| panic!("{:?}", output.diagnostics));
            let archive = ModArchive::from_fretpak(&bytes, &options.mount_profile).unwrap();
            let (mut tree, mut store) = (UiTree::new(), DataStore::new());
            let mut mount = host
                .mount(
                    "Main",
                    &mut tree,
                    &mut store,
                    BundleMountOptions::default()
                        .with(|options| options.package = Some("mod_host")),
                )
                .unwrap();
            let admitted = mount.mount_mod(&archive, &mut tree, &mut store).unwrap();
            assert_eq!(admitted.stale_parts(), 0);
            mount.flush(&mut tree, &mut store).unwrap();
            for (key, opacity) in [("inventory", 0.25), ("shop", shop_opacity)] {
                let node = tree.find_by_key(mount.root(), key).unwrap();
                assert_eq!(tree.style(node).unwrap().opacity, opacity, "{key}");
            }
        }
        fs.insert_text(
            "patch/src/main.fret",
            "@fret(1)\n@mod override InventoryCard { part surface { scale: 1.25 } }\n",
        );
        let rejected = fret_compiler::compile_package(&fs, "patch", None, &options);
        assert!(rejected.fretpak.is_none());
        assert!(
            rejected
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "E412"),
            "{:?}",
            rejected.diagnostics
        );
    }

    #[test]
    fn mod_applies_to_renamed_app_reexport_and_mod_local_alias() {
        let mut fs = mod_host_fs(
            "@fret(1)\nexport { Card as Panel } from \"widgets\"\n\
             export component Main() { Panel() }\n",
        );
        fs.insert_text("fret.toml", "[workspace]\nmembers = ['host', 'patch']\n");
        fs.insert_text(
            "host/fret.toml",
            "[package]\nname = 'mod_host'\nversion = '1.4.2'\nrole = 'app'\nentry = 'src/main.fret'\n\
             [exports]\n'.' = 'src/main.fret'\n[dependencies]\nwidgets = { path = '../widgets' }\n",
        );
        fs.insert_text(
            "widgets/fret.toml",
            "[package]\nname = 'widgets'\nversion = '1.0.0'\nrole = 'library'\n\
             [exports]\n'.' = 'src/card.fret'\n",
        );
        fs.insert_text(
            "widgets/src/card.fret",
            "@fret(1)\nexport component Card() { row(key: \"card\", opacity: 0.875) as export part surface: Skin<Paint> }\n",
        );
        fs.insert_text(
            "patch/fret.toml",
            "[package]\nname = 'mod_patch'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/main.fret'\n\
             [mod]\ntarget = 'mod_host'\ntarget_version = '>=1.0, <2.0'\n",
        );
        let options = CompileOptions::default();
        let host = FretBundle::compile_package(&fs, "host", None, &options).unwrap();
        assert_eq!(host.entry_names().unwrap(), ["Main", "Panel"]);
        for (declaration, target) in [
            ("", "Panel"),
            ("import { Panel as Local } from \"mod_host\"", "Local"),
        ] {
            fs.insert_text(
                "patch/src/main.fret",
                format!(
                    "@fret(1)\n{declaration}\n@mod override {target} {{ part surface {{ opacity: 0.25 }} }}\n"
                ),
            );
            let output = fret_compiler::compile_package(&fs, "patch", None, &options);
            let bytes = output
                .fretb
                .as_ref()
                .unwrap_or_else(|| panic!("{:?}", output.diagnostics));
            assert_eq!(
                &bytes[16..32],
                &fret_compiler::blake3_128_domain(fret_loader::DOMAIN_PKGID, b"mod_host", &[]),
            );
            let packed = output
                .fretpak
                .unwrap_or_else(|| panic!("{:?}", output.diagnostics));
            let archive = ModArchive::from_fretpak(&packed, &options.mount_profile).unwrap();
            for entry in ["Main", "Panel", "Card"] {
                let (mut tree, mut store) = (UiTree::new(), DataStore::new());
                let mut mounted = host
                    .mount(
                        entry,
                        &mut tree,
                        &mut store,
                        BundleMountOptions::default()
                            .with(|options| options.package = Some("mod_host")),
                    )
                    .unwrap();
                let card = tree.find_by_key(mounted.root(), "card").unwrap();
                assert_eq!(tree.style(card).unwrap().opacity, 0.875);
                assert_eq!(
                    mounted
                        .mount_mod(&archive, &mut tree, &mut store)
                        .unwrap()
                        .stale_parts(),
                    0
                );
                mounted.flush(&mut tree, &mut store).unwrap();
                assert_eq!(
                    tree.style(card).unwrap().opacity,
                    0.25,
                    "{target} / {entry}"
                );
            }
        }
    }

    fn mod_mount_host(
        source: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        profile: MountProfile,
    ) -> Result<MountedBundle, BundleError> {
        let bundle = FretBundle::compile_package(
            &mod_host_fs(source),
            "host",
            None,
            &CompileOptions::default(),
        )?;
        bundle.mount(
            "ModHost",
            tree,
            store,
            BundleMountOptions::default()
                .with(|options| options.package = Some("mod_host"))
                .with_schema_names(&["ModPalette"])
                .with(|options| options.profile = profile),
        )
    }

    fn mod_opacity(tree: &UiTree, mount: &MountedBundle, handle: &str) -> Result<f32, LoadError> {
        let node = mount.named_node(handle).ok_or(BAD_FIXTURE)?;
        Ok(tree.style(node).ok_or(BAD_FIXTURE)?.opacity)
    }

    #[test]
    fn atomic_guard_reference_matrix() -> Result<(), BundleError> {
        use fret_core::PseudoState as P;
        // Independent interpreter. Each nested guard inherits the receivers
        // explicitly inspected by its parents, including under negation.
        enum Guard<'a> {
            Read(usize, P),
            Not(&'a Guard<'a>),
            And(&'a Guard<'a>, &'a Guard<'a>),
            Or(&'a Guard<'a>, &'a Guard<'a>),
            Nested(&'a Guard<'a>, &'a Guard<'a>),
        }
        use Guard::*;
        impl Guard<'_> {
            fn explicit(&self) -> usize {
                match self {
                    Read(i, k) if *k == P::DISABLED => 1 << i,
                    Read(..) => 0,
                    Not(x) | Nested(x, _) => x.explicit(),
                    And(x, y) | Or(x, y) => x.explicit() | y.explicit(),
                }
            }
            fn eval(&self, states: &[P], outer: usize) -> bool {
                let explicit = outer | self.explicit();
                let read = |g: &Guard<'_>| g.eval(states, explicit);
                match self {
                    Read(i, k) => {
                        states[*i].contains(*k)
                            && (!k.intersects(
                                P::HOVERED
                                    | P::ACTIVE
                                    | P::FOCUSED
                                    | P::FOCUS_VISIBLE
                                    | P::FOCUS_WITHIN
                                    | P::FOCUS_VISIBLE_WITHIN
                                    | P::DRAG_OVER
                                    | P::DRAGGING
                                    | P::RESIZING,
                            ) || explicit & (1 << i) != 0
                                || !states[*i].contains(P::DISABLED))
                    }
                    Not(x) => !read(x),
                    And(x, y) | Nested(x, y) => read(x) && read(y),
                    Or(x, y) => read(x) || read(y),
                }
            }
        }
        let (hover, checked, disabled) = (
            Read(0, P::HOVERED),
            Read(0, P::CHECKED),
            Read(0, P::DISABLED),
        );
        let enabled = Not(&disabled);
        // The winning declaration is the last active writer in the highest tier.
        let winner = |states: &[P], rules: &[(&Guard<'_>, u8, f32)], rest: f32| {
            rules
                .iter()
                .filter(|(guard, _, _)| guard.eval(states, 0))
                .max_by_key(|(_, tier, _)| *tier)
                .map_or(rest, |(_, _, value)| *value)
        };
        let competition = "when .disabled {opacity:0.25} when .hover {opacity:0.625} when .checked {opacity:0.75}";
        let source = format!(
            "@fret(1)\nskin Feedback {{{competition}}} export component Main(){{col {{frame &a(skin:Feedback);frame &b {{{competition}}}}}}}"
        );
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut m = FretBundle::compile_single_module(&source)?.mount(
            "Main",
            &mut tree,
            &mut store,
            Default::default(),
        )?;
        for bits in 0..8 {
            let mut state = P::empty();
            let nodes = ["a", "b"].map(|name| m.named_node(name).unwrap());
            for (i, p) in [P::DISABLED, P::HOVERED, P::CHECKED]
                .into_iter()
                .enumerate()
            {
                let on = bits & (1 << i) != 0;
                state.set(p, on);
                for node in nodes {
                    tree.set_pseudo_state(node, p, on);
                }
            }
            m.flush(&mut tree, &mut store)?;
            let expected = winner(
                &[state],
                &[
                    (&disabled, 2, 0.25),
                    (&hover, 1, 0.625),
                    (&checked, 1, 0.75),
                ],
                1.,
            );
            for node in nodes {
                assert_eq!(tree.style(node).unwrap().opacity, expected, "{bits}");
            }
        }
        for (expr, guard) in [
            (".hover || .checked", Or(&hover, &checked)),
            (".hover && .checked", And(&hover, &checked)),
            (".disabled && .hover", And(&disabled, &hover)),
            ("!.disabled && .hover", And(&enabled, &hover)),
            ("!.hover", Not(&hover)),
            (".hover == false", Not(&hover)),
            (".hover == true || .checked", Or(&hover, &checked)),
            ("!(.hover || .checked)", Not(&Or(&hover, &checked))),
            (".disabled {when .hover", Nested(&disabled, &hover)),
        ] {
            let end = if matches!(guard, Nested(..)) { "}" } else { "" };
            let rule = format!("when {expr} {{opacity:0.5}}{end}");
            let host = MOD_HOST
                .replace(
                    "export component ModHost",
                    &format!("skin Surface {{{rule}}} export component ModHost"),
                )
                .replace(
                    "row &badge(opacity: 0.875) as export part badge: Skin<Paint, Typography>",
                    &format!("row &inline {{{rule}}} row &skin_node(skin:Surface)"),
                );
            let profile = MountProfile::default();
            let patch = format!("@mod override ModHost {{part card {{{rule}}}}}");
            let archive = ModArchive::from_fretpak(&mod_pack_for(&host, &patch, None)?, &profile)?;
            let (mut tree, mut store) = (UiTree::new(), DataStore::new());
            let mut mount = mod_mount_host(&host, &mut tree, &mut store, profile)?;
            mount.mount_mod(&archive, &mut tree, &mut store)?;
            let nodes = ["skin_node", "inline", "card"].map(|n| mount.named_node(n).unwrap());
            for bits in 0..8 {
                let mut state = P::empty();
                for (n, kind) in [P::DISABLED, P::HOVERED, P::CHECKED]
                    .into_iter()
                    .enumerate()
                {
                    let on = bits & (1 << n) != 0;
                    state.set(kind, on);
                    for node in nodes {
                        tree.set_pseudo_state(node, kind, on);
                    }
                }
                mount.flush(&mut tree, &mut store)?;
                for (node, rest) in nodes.into_iter().zip([1., 1., 0.875]) {
                    assert_eq!(
                        tree.style(node).unwrap().opacity,
                        winner(&[state], &[(&guard, 1, 0.5)], rest),
                        "{expr} {state:?} {node:?}"
                    );
                }
            }
        }
        // Scope and handle projections are bound to component instances.
        // Exercise all receiver combinations independently of the self flags.
        let source = r#"@fret(1)
export component Main() { col {
    frame &handle { when &trigger.hover || .checked { opacity:0.5 } }
    col &card @state_scope(card) {
        frame &scope_read { when scope::card.hover || .selected { opacity:0.5 } }
    }
    frame &trigger
    frame &local { when .disabled && &trigger.hover { opacity:0.5 } }
    frame &same { when &trigger.disabled { when &trigger.hover { opacity:0.5 } } }
}}"#;
        let bundle = FretBundle::compile_single_module(source)?;
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = bundle.mount("Main", &mut tree, &mut store, Default::default())?;
        let target = Read(1, P::HOVERED);
        let card = Read(2, P::HOVERED);
        let remote_disabled = Read(1, P::DISABLED);
        let selected = Read(0, P::SELECTED);
        let cases = [
            ("handle", Or(&target, &checked)),
            ("scope_read", Or(&card, &selected)),
            ("local", And(&disabled, &target)),
            ("same", Nested(&remote_disabled, &target)),
        ]
        .map(|(name, guard)| (mount.named_node(name).unwrap(), guard));
        for bits in 0..128 {
            let mut states = [P::empty(); 3];
            for (bit, (receiver, kind)) in [
                (0, P::DISABLED),
                (0, P::CHECKED),
                (0, P::SELECTED),
                (1, P::DISABLED),
                (1, P::HOVERED),
                (2, P::DISABLED),
                (2, P::HOVERED),
            ]
            .into_iter()
            .enumerate()
            {
                let active = bits & (1 << bit) != 0;
                states[receiver].set(kind, active);
                if receiver == 0 {
                    for (node, _) in &cases {
                        tree.set_pseudo_state(*node, kind, active);
                    }
                } else {
                    tree.set_pseudo_state(
                        mount
                            .named_node(if receiver == 1 { "trigger" } else { "card" })
                            .unwrap(),
                        kind,
                        active,
                    );
                }
            }
            mount.flush(&mut tree, &mut store)?;
            for (node, guard) in &cases {
                assert_eq!(
                    tree.style(*node).unwrap().opacity,
                    if guard.eval(&states, 0) { 0.5 } else { 1. },
                    "{node:?} {states:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn mod_transition_spread_matches_direct_playback() -> Result<(), BundleError> {
        let body = "@transition(prop: .opacity, duration: 200ms, curve: .linear); when .hover {opacity:0.25}";
        for (patch, total) in [
            (format!("@mod override ModHost {{part card {{{body}}}}}"), 1),
            (
                format!("skin Fade {{{body}}} @mod override ModHost {{part card {{...Fade}}}}"),
                2,
            ),
        ] {
            let profile = MountProfile::default();
            let archive = mod_archive(&patch, &profile)?;
            // Admission also counts the standalone skin's track. The override
            // itself must encode one live track and exactly one track record.
            assert_eq!(archive.bundle().admission().concurrent_anim_tracks, total);
            let section = SafeBytes::new(
                archive
                    .bundle()
                    .section(SectionKind::ModOverrides)
                    .ok_or(BAD_FIXTURE)?,
            );
            assert_eq!(section.u32_le(0), Some(1));
            assert_eq!(section.u8_at(16 + 17), Some(1));
            assert_eq!(section.u32_le(16 + 28), Some(1));
            let (mut tree, mut store) = (UiTree::new(), DataStore::new());
            let mut mount = mod_mount_host(MOD_HOST, &mut tree, &mut store, profile)?;
            mount.mount_mod(&archive, &mut tree, &mut store)?;
            mount.flush(&mut tree, &mut store)?;
            let card = mount.named_node("card").ok_or(BAD_FIXTURE)?;
            tree.set_pseudo_state(card, fret_core::PseudoState::HOVERED, true);
            mount.flush(&mut tree, &mut store)?;
            assert!(tree.tick_animations(0.1));
            assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.5625);
            assert!(tree.tick_animations(0.1));
            assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.25);
        }
        Ok(())
    }
    #[test]
    fn mod_spreads_inherit_guard_and_part_grant() -> Result<(), BundleError> {
        let patch = "skin Accent {when .hover {opacity:0.5}} @mod override ModHost {part card {when .disabled {...Accent}}}";
        let profile = MountProfile::default();
        let archive = mod_archive(patch, &profile)?;
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = mod_mount_host(MOD_HOST, &mut tree, &mut store, profile)?;
        mount.mount_mod(&archive, &mut tree, &mut store)?;
        let node = mount.named_node("card").unwrap();
        tree.set_pseudo_state(node, fret_core::PseudoState::HOVERED, true);
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.875);
        tree.set_pseudo_state(node, fret_core::PseudoState::DISABLED, true);
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.5);
        let error = mod_pack(&patch.replace("opacity:0.5", "font_size:20dp"), None).unwrap_err();
        assert!(format!("{error:?}").contains("E412"), "{error:?}");
        Ok(())
    }

    fn mod_mount_prior(
        mount: &mut MountedBundle,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<ModRuntimeId, BundleError> {
        let archive = mod_archive(MOD_PRIOR, &MountProfile::default())?;
        let baseline = mount.pool_watermark();
        let id = mount
            .mount_mod(&archive, tree, store)?
            .id()
            .ok_or(BAD_FIXTURE)?;
        mount.flush(tree, store)?;
        assert_ne!(mount.pool_watermark(), baseline);
        assert_eq!(mod_opacity(tree, mount, "card")?, 0.75);
        Ok(id)
    }

    #[test]
    fn presentation_reload_drops_rolled_back_mod_layers() -> Result<(), BundleError> {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = mod_mount_host(MOD_HOST, &mut tree, &mut store, MountProfile::default())?;
        let baseline = mount.pool_watermark();
        let id = mod_mount_prior(&mut mount, &mut tree, &mut store)?;
        assert!(tree.rollback_mod_runtime(id));
        let bundle = FretBundle::compile_package(
            &mod_host_fs(MOD_HOST),
            "host",
            None,
            &CompileOptions::default(),
        )?;
        mount.reload(
            &bundle,
            "ModHost",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with(|options| options.package = Some("mod_host"))
                .with_schema_names(&["ModPalette"]),
        )?;
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.875);
        assert_eq!(mount.pool_watermark(), baseline);
        assert!(!mount.unmount_mod(id, &mut tree)?);
        Ok(())
    }

    #[test]
    fn compatible_reload_keeps_the_active_mod_registration() -> Result<(), BundleError> {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = mod_mount_host(MOD_HOST, &mut tree, &mut store, MountProfile::default())?;
        let id = mod_mount_prior(&mut mount, &mut tree, &mut store)?;
        let generation = mount.structure_generation();
        let next = MOD_HOST.replace("col {", "col { frame &added");
        let bundle = FretBundle::compile_package(
            &mod_host_fs(&next),
            "host",
            None,
            &CompileOptions::default(),
        )?;
        mount.reload(
            &bundle,
            "ModHost",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with(|options| options.package = Some("mod_host"))
                .with_schema_names(&["ModPalette"]),
        )?;
        assert_eq!(mount.structure_generation(), generation + 1);
        assert_eq!(tree.mod_runtime_state(id), Some(ModRuntimeState::Active));
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.75);
        assert!(mount.unmount_mod(id, &mut tree)?);
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.875);
        Ok(())
    }

    #[test]
    fn mod_stale_part_skips_only_the_removed_export() -> Result<(), BundleError> {
        let profile = MountProfile::default();
        let archive = mod_archive(MOD_TWO_PARTS, &profile)?;
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let evolved = MOD_HOST.replace("as export part badge", "as part badge");
        let mut mount = mod_mount_host(&evolved, &mut tree, &mut store, profile)?;
        let initial = mount.pool_watermark();
        let admitted = mount.mount_mod(&archive, &mut tree, &mut store)?;
        assert_eq!(admitted.diagnostic_code(), Some("W601"));
        assert_eq!(admitted.stale_parts(), 1);
        let id = admitted.id().ok_or(BAD_FIXTURE)?;
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.5);
        assert_eq!(mod_opacity(&tree, &mount, "badge")?, 0.875);
        assert!(mount.unmount_mod(id, &mut tree)?);
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(mount.pool_watermark(), initial);
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.875);
        Ok(())
    }

    #[test]
    fn mod_revoked_capability_preserves_prior_overlay_and_watermark() -> Result<(), BundleError> {
        let profile = MountProfile::default();
        let candidate = mod_archive(MOD_TWO_PARTS, &profile)?;
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let evolved = MOD_HOST.replace("Skin<Paint, Typography>", "Skin<Typography>");
        let mut mount = mod_mount_host(&evolved, &mut tree, &mut store, profile)?;
        let prior = mod_mount_prior(&mut mount, &mut tree, &mut store)?;
        let watermark = mount.pool_watermark();

        let rejected = mount.mount_mod(&candidate, &mut tree, &mut store);
        assert_eq!(
            rejected.as_ref().err().map(BundleError::diagnostic_code),
            Some("W602")
        );
        assert_eq!(mount.pool_watermark(), watermark);
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(tree.mod_runtime_state(prior), Some(ModRuntimeState::Active));
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.75);
        assert_eq!(mod_opacity(&tree, &mount, "badge")?, 0.875);
        Ok(())
    }

    #[test]
    fn mod_retyped_token_rejects_overlay_and_preserves_prior_watermark() -> Result<(), BundleError>
    {
        let profile = MountProfile::default();
        let candidate = mod_archive(
            r#"import { ModPalette } from "mod_host"
@mod override ModHost { part card { bg: $ModPalette.accent; opacity: 0.5 } }
"#,
            &profile,
        )?;
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let evolved = MOD_HOST.replace("accent: Color = #fff", "accent: Length = 4dp");
        let mut mount = mod_mount_host(&evolved, &mut tree, &mut store, profile)?;
        let prior = mod_mount_prior(&mut mount, &mut tree, &mut store)?;
        let watermark = mount.pool_watermark();

        let rejected = mount.mount_mod(&candidate, &mut tree, &mut store);
        assert_eq!(
            rejected.as_ref().err().map(BundleError::diagnostic_code),
            Some("E612")
        );
        assert_eq!(mount.pool_watermark(), watermark);
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(tree.mod_runtime_state(prior), Some(ModRuntimeState::Active));
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.75);
        Ok(())
    }

    #[test]
    fn mod_enum_token_requires_matching_nominal_discriminants() -> Result<(), BundleError> {
        let profile = MountProfile::default();
        let archive = mod_archive(
            r#"import { ModPalette } from "mod_host"
@mod override ModHost { part card { opacity: $ModPalette.tone == .Urgent ? 0.5 : 0.25 } }
"#,
            &profile,
        )?;
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut mount = mod_mount_host(MOD_HOST, &mut tree, &mut store, profile)?;
        let valid = mount.mount_mod(&archive, &mut tree, &mut store)?;
        assert!(valid.id().is_some());
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.5);

        for variants in ["Urgent, Calm", "Calm, Urgent, Critical"] {
            let evolved = MOD_HOST.replace("Calm, Urgent", variants);
            let mut tree = UiTree::new();
            let mut store = DataStore::new();
            let mut mount = mod_mount_host(&evolved, &mut tree, &mut store, profile)?;
            let watermark = mount.pool_watermark();
            let error = mount
                .mount_mod(&archive, &mut tree, &mut store)
                .unwrap_err();
            assert!(matches!(
                error,
                BundleError::Load(LoadError::TokenAbiMismatch)
            ));
            assert_eq!(error.diagnostic_code(), "E612");
            assert_eq!(mount.pool_watermark(), watermark);
            assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.875);
        }
        Ok(())
    }

    #[test]
    fn archive_mount_rechecks_wide_length_limits_and_signature_policy() -> Result<(), BundleError> {
        let bytes = mod_pack(MOD_PRIOR, None)?;
        let raw = SafeBytes::new(&bytes);
        let bundle_len = raw.u32_le(FRETPAK_HEADER_LEN + 24).ok_or(BAD_FIXTURE)?;
        let wide = MountProfile::default().with(|profile| {
            profile.max_mod_pak_bytes = (1u64 << 32) + bytes.len() as u64 - 1;
            profile.max_mod_bundle_bytes = bundle_len;
        });
        let archive = ModArchive::from_fretpak(&bytes, &wide)?;
        for (profile, expected) in [
            (wide, None),
            (
                wide.with(|profile| profile.max_mod_bundle_bytes = bundle_len - 1),
                Some("E608"),
            ),
            (
                wide.with(|profile| profile.max_mod_pak_bytes = bytes.len() as u64 - 1),
                Some("E608"),
            ),
            (
                wide.with(|profile| profile.require_ed25519_signature = true),
                Some("E614"),
            ),
        ] {
            let mut tree = UiTree::new();
            let mut store = DataStore::new();
            let mut mount = mod_mount_host(MOD_HOST, &mut tree, &mut store, profile)?;
            let result = mount.mount_mod(&archive, &mut tree, &mut store);
            assert_eq!(
                result.as_ref().err().map(BundleError::diagnostic_code),
                expected
            );
        }
        Ok(())
    }

    #[test]
    fn mod_decoded_asset_quota_is_cumulative_and_rolls_back_at_frame_boundary()
    -> Result<(), BundleError> {
        let profile =
            MountProfile::default().with(|profile| profile.max_mod_texture_atlas_bytes = 16);
        let a = ModArchive::from_fretpak(&mod_pack(MOD_PRIOR, Some((2, 2)))?, &profile)?;
        let b = ModArchive::from_fretpak(&mod_pack(MOD_TWO_PARTS, Some((4, 1)))?, &profile)?;
        assert_eq!(a.bundle().admission().texture_atlas_bytes, 16);
        assert_eq!(b.bundle().admission().texture_atlas_bytes, 16);
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut mount = mod_mount_host(MOD_HOST, &mut tree, &mut store, profile)?;
        let first = mount
            .mount_mod(&a, &mut tree, &mut store)?
            .id()
            .ok_or(BAD_FIXTURE)?;
        mount.flush(&mut tree, &mut store)?;
        let watermark = mount.pool_watermark();
        let rejected = mount.mount_mod(&b, &mut tree, &mut store);
        assert_eq!(
            rejected.as_ref().err().map(BundleError::diagnostic_code),
            Some("W603")
        );
        assert_eq!(mount.pool_watermark(), watermark);
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.75);

        let c = mod_archive(MOD_TWO_PARTS, &profile)?;
        let second = mount
            .mount_mod(&c, &mut tree, &mut store)?
            .id()
            .ok_or(BAD_FIXTURE)?;
        mount.flush(&mut tree, &mut store)?;
        let before_frame = mount.pool_watermark();
        assert_ne!(before_frame, watermark);
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.5);
        let usage = ModFrameUsage::default().with(|config| {
            config.resources =
                ModRuntimeUsage::default().with(|options| options.texture_atlas_bytes = 1)
        });
        assert_eq!(
            tree.record_mod_runtime_usage(second, usage),
            Some(ModRuntimeState::Quarantined)
        );
        assert_eq!(mount.pool_watermark(), before_frame);
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.5);

        mount.flush(&mut tree, &mut store)?;
        assert_eq!(
            tree.mod_runtime_state(second),
            Some(ModRuntimeState::RolledBack)
        );
        assert_eq!(tree.mod_runtime_state(first), Some(ModRuntimeState::Active));
        let diagnostics = tree.last_mod_frame_diagnostics();
        assert_eq!(diagnostics.len(), 1);
        let diagnostic = diagnostics.first().ok_or(BAD_FIXTURE)?;
        assert_eq!(
            (diagnostic.mod_id(), diagnostic.diagnostic().code()),
            (second, "W603")
        );
        assert_eq!(mount.pool_watermark(), watermark);
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.75);
        assert_eq!(mod_opacity(&tree, &mount, "badge")?, 0.875);
        Ok(())
    }

    #[test]
    fn mod_motion_bounds_are_checked_before_publication() -> Result<(), BundleError> {
        let profile = MountProfile::default();
        let mut pak = mod_pack(
            r#"keyframes fade { to { opacity: 1.0 } }
@mod override ModHost {
    part card { @animation(frames: fade, track: "fade", duration: 1ms, iterations: 1) }
}
"#,
            None,
        )?;
        let archive = ModArchive::from_fretpak(&pak, &profile)?;
        let overrides = archive
            .bundle()
            .section_entry(SectionKind::ModOverrides)
            .ok_or(BAD_FIXTURE)?;
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut mount = mod_mount_host(MOD_HOST, &mut tree, &mut store, profile)?;
        let prior = mod_mount_prior(&mut mount, &mut tree, &mut store)?;
        let watermark = mount.pool_watermark();

        let raw = SafeBytes::new(&pak);
        let bundle_offset =
            usize::try_from(raw.u64_le(FRETPAK_HEADER_LEN + 16).ok_or(BAD_FIXTURE)?)
                .map_err(|_| BAD_FIXTURE)?;
        let bundle_len = raw.u32_le(FRETPAK_HEADER_LEN + 24).ok_or(BAD_FIXTURE)? as usize;
        let fretb = pak
            .get_mut(bundle_offset..bundle_offset + bundle_len)
            .ok_or(BAD_FIXTURE)?;
        let overrides = overrides.byte_offset as usize;
        let raw = SafeBytes::new(fretb);
        assert_eq!(raw.u32_le(overrides), Some(1));
        assert_eq!(raw.u32_le(overrides + 36), Some(0));
        assert_eq!(raw.u32_le(overrides + 44), Some(1));
        let iterations = overrides + 16 + 32 + 8;
        fretb
            .get_mut(iterations..iterations + 4)
            .ok_or(BAD_FIXTURE)?
            .copy_from_slice(&17.0f32.to_le_bytes());
        let content_hash = blake3_128_domain(
            DOMAIN_CONTENT,
            fretb.get(..FRETB_DIGEST_OFFSET).ok_or(BAD_FIXTURE)?,
            fretb.get(FRETB_HEADER_LEN..).ok_or(BAD_FIXTURE)?,
        );
        fretb
            .get_mut(FRETB_DIGEST_OFFSET..FRETB_HEADER_LEN)
            .ok_or(BAD_FIXTURE)?
            .copy_from_slice(&content_hash);
        let payload_hash = blake3_128(fretb);
        pak.get_mut(FRETPAK_HEADER_LEN..FRETPAK_HEADER_LEN + 16)
            .ok_or(BAD_FIXTURE)?
            .copy_from_slice(&payload_hash);
        let dir_hash = blake3_128_domain(
            DOMAIN_FRETPAK,
            pak.get(..32).ok_or(BAD_FIXTURE)?,
            pak.get(FRETPAK_HEADER_LEN..FRETPAK_HEADER_LEN + FRETPAK_ENTRY_LEN)
                .ok_or(BAD_FIXTURE)?,
        );
        pak.get_mut(32..FRETPAK_HEADER_LEN)
            .ok_or(BAD_FIXTURE)?
            .copy_from_slice(&dir_hash);

        let malformed = ModArchive::from_fretpak(&pak, &profile)?;
        let rejected = mount.mount_mod(&malformed, &mut tree, &mut store);
        assert_eq!(
            rejected.as_ref().err().map(BundleError::diagnostic_code),
            Some("E613")
        );
        assert_eq!(mount.pool_watermark(), watermark);
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(tree.mod_runtime_state(prior), Some(ModRuntimeState::Active));
        assert_eq!(mod_opacity(&tree, &mount, "card")?, 0.75);
        Ok(())
    }

    #[test]
    fn repeated_export_parts_charge_each_live_mod_binding() -> Result<(), BundleError> {
        let profile = MountProfile::default();
        let archive = mod_archive(
            r#"import { ModPalette } from "mod_host"
@mod override ModHost { part card { bg: with_alpha($ModPalette.accent, ratio(0.5)) } }
"#,
            &profile,
        )?;
        let app =
            format!("{MOD_HOST}\nexport component App() {{ col {{ ModHost(); ModHost() }} }}");
        let bundle = FretBundle::compile_package(
            &mod_host_fs(&app),
            "host",
            None,
            &CompileOptions::default(),
        )?;
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut mount = bundle.mount(
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with(|options| options.package = Some("mod_host"))
                .with_schema_names(&["ModPalette"])
                .with(|options| options.profile = profile),
        )?;
        let prior = mod_mount_prior_for_repeated_parts(&mut mount, &mut tree, &mut store)?;
        let watermark = mount.pool_watermark();
        let id = mount
            .mount_mod(&archive, &mut tree, &mut store)?
            .id()
            .ok_or(BAD_FIXTURE)?;
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(
            tree.mod_runtime_state(id),
            Some(ModRuntimeState::Quarantined)
        );
        mount.flush(&mut tree, &mut store)?;
        assert_eq!(
            tree.mod_runtime_state(id),
            Some(ModRuntimeState::RolledBack)
        );
        assert_eq!(tree.mod_runtime_state(prior), Some(ModRuntimeState::Active));
        assert_eq!(mount.pool_watermark(), watermark);
        assert_eq!(
            tree.last_mod_frame_diagnostics()[0]
                .diagnostic()
                .usage()
                .dynamic_ink_slots,
            2
        );
        Ok(())
    }

    fn mod_mount_prior_for_repeated_parts(
        mount: &mut MountedBundle,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<ModRuntimeId, BundleError> {
        let archive = mod_archive(MOD_PRIOR, &MountProfile::default())?;
        mount
            .mount_mod(&archive, tree, store)?
            .id()
            .ok_or_else(|| BAD_FIXTURE.into())
    }
}

#[test]
fn bg_clip_projects_padding_box_and_border_box() {
    use fret_render::BackgroundClip;

    let bundle = app(r#"@fret(1)
export component App() {
    col {
        frame &pad(bg: #222, bg_clip: .padding_box) {}
        frame &border(bg: #222, bg_clip: .border_box) {}
    }
}
"#);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = bundle
        .mount("App", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let pad = mount.named_node("pad").unwrap();
    let border = mount.named_node("border").unwrap();
    assert_eq!(
        style(&tree, pad).decoration.map(|d| d.background_clip),
        Some(BackgroundClip::PaddingBox)
    );
    assert_eq!(
        style(&tree, border)
            .decoration
            .map_or(BackgroundClip::BorderBox, |d| d.background_clip),
        BackgroundClip::BorderBox
    );
}

#[test]
fn relay_slot_falls_back_when_unsupplied_and_respects_empty_fill() {
    let bundle = app(r#"@fret(1)
component Leaf() {
    row {
        slot prefix { text("fallback") }
    }
}
component Mid() {
    Leaf() {
        fill prefix => slot prefix }
}
export component App() {
    col {
        row &unsupplied { Mid() }
        row &empty { Mid() { fill prefix {} } }
        row &custom { Mid() { fill prefix { text("custom") } } }
    }
}
"#);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = bundle
        .mount("App", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let texts = |root| {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if let Some(t) = tree.text_content(id) {
                out.push(t.as_str().to_owned());
            }
            stack.extend(tree.children(id).iter().rev().copied());
        }
        out
    };
    assert_eq!(
        texts(mount.named_node("unsupplied").unwrap()),
        vec!["fallback"]
    );
    assert!(texts(mount.named_node("empty").unwrap()).is_empty());
    assert_eq!(texts(mount.named_node("custom").unwrap()), vec!["custom"]);
}

#[test]
fn self_backed_inout_forwards_to_child_component_and_exposes_state_path() {
    let blueprint = parse_blueprint(
        r#"@fret(1)
component Inner(inout query: String = state("inner")) {
    text(query, key: "out")
}
export component App(inout query: String = state("seed")) {
    Inner(query <=>? query)
}
"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = mount_blueprint(&mut tree, &mut store, blueprint, "App", None).unwrap();
    let path = mount
        .state_path(None, "query")
        .expect("self-backed inout path");
    assert_eq!(store.get(path), Some(&UiValue::from("seed")));
    let out = tree.find_by_key(mount.root(), "out").unwrap();
    assert_eq!(text(&tree, out), "seed");

    assert!(store.set(path, UiValue::from("updated")));
    let _ = mount.flush(&mut tree, &mut store);
    assert_eq!(text(&tree, out), "updated");
}

#[test]
fn plain_text_preserves_controller_formatted_text_across_style_reeval() {
    let bundle = app(r#"@fret(1)
export component App() {
    text &field("") {
        when .hover { color: #ff0000 }
    }
}
"#);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = bundle
        .mount("App", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let field = mount.named_node("field").unwrap();
    tree.set_text_input(field, Some(fret_core::text::TextEditConfig::default()));
    tree.node_mut(field).unwrap().set_text("1.50").unwrap();

    tree.set_pseudo_state(field, fret_core::PseudoState::HOVERED, true);
    assert!(
        mount
            .publish_resumed_bindings(&mut tree, &mut store)
            .unwrap()
    );
    assert_eq!(text(&tree, field), "1.50");
}

#[test]
fn dynamic_multiple_toggle_group_preserves_each_specialized_payload() {
    let single =
        "Choice(value: one, multiple: false) { on changed(next) => emit self::single(next) }";
    let multi =
        "Choice(value: many, multiple: true) { on changed(next) => emit self::multi(next) }";
    for (a, b) in [(single, multi), (multi, single)] {
        let source = format!(
            r#"@fret(1)
component Choice<T>(value: T, multiple: Bool) {{
    event changed(T)
    toggle_group(value: value, multiple: multiple) {{
        on change(next) => emit self::changed(next)
        row @wire(headless::ToggleGroup::Item)
    }}
}}
export component Main() {{
    event single(String?)
    event multi(List<String>)
    state one: String? = "item"
    state many: List<String> = ["item"]
    col {{ {a}
          {b} }}
}}
"#
        );
        for source in [
            &source,
            &source
                .replace("String", "RowKey")
                .replace("\"item\"", "7u64"),
        ] {
            let bundle = FretBundle::compile_single_module(source).unwrap();
            bundle
                .mount(
                    "Main",
                    &mut UiTree::new(),
                    &mut DataStore::new(),
                    BundleMountOptions::default(),
                )
                .unwrap();
        }
    }
}

#[test]
fn binderless_dynamic_multiple_needs_no_payload_type() {
    let image = app(r#"@fret(1)
export component Main(m: Bool = false) {
    toggle_group(multiple: m) { on change => {}; row @wire(headless::ToggleGroup::Item) }
}"#);
    image
        .mount(
            "Main",
            &mut UiTree::new(),
            &mut DataStore::new(),
            Default::default(),
        )
        .unwrap();
}

#[test]
fn partially_excluded_root_shorthands_keep_sibling_atoms() {
    for (cap, input, ty, default, shorthand, value, siblings) in [
        (
            "BoxLayout",
            "pad_start",
            "Length",
            "0dp",
            "pad",
            "8dp",
            &["pad-end", "pad-top", "pad-bottom"][..],
        ),
        (
            "Placement",
            "margin_start",
            "Length",
            "0dp",
            "margin",
            "8dp",
            &["margin-end", "margin-top", "margin-bottom"][..],
        ),
        ("Placement", "w", "Length", "0dp", "size", "8dp", &["h"][..]),
        (
            "BoxLayout",
            "gap_x",
            "Length",
            "0dp",
            "gap",
            "8dp",
            &["row-gap"][..],
        ),
        (
            "LayoutShared",
            "overflow_x",
            "Bool",
            "false",
            "overflow",
            ".clip",
            &["overflow-y"][..],
        ),
    ] {
        let (receiver, host) = if shorthand == "overflow" {
            (
                "component Surface(overflow_x: Bool, ...root: Props<LayoutShared - overflow_x>) { row(...root, overflow_x: overflow_x ? .clip : .visible) }",
                "Surface",
            )
        } else {
            ("", "row")
        };
        let source = format!(
            "@fret(1)\n{receiver}\ncomponent Panel({input}: {ty} = {default}, ...root: Props<{cap}>) {{ {host}(...root<{cap} - {input}>, {input}: {input}) }}\nexport component Main() {{ Panel({shorthand}: {value}) }}"
        );
        let image = app(&source);
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut options = BundleMountOptions::default();
        options.capture_properties = true;
        let mount = image.mount("Main", &mut tree, &mut store, options).unwrap();
        let panel = mount
            .live_nodes()
            .find(|&node| mount.live_tag(node) == Some("row"))
            .unwrap();
        for sibling in siblings {
            assert!(
                mount.active_property(&store, panel, sibling).is_some(),
                "{source} {sibling}"
            );
        }
    }
}
