//! Compile both sides of the controller and visual part boundary from source.
use fret_base::{BaseRuntime, CONTROL_TAGS, ControlEvent, ControlInput};
use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package_with_host_tags};
use fret_core::{
    ChangeSource, PointerButton, PointerId, SeatId, UiTree,
    input::PointerPhase,
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::{
    DataStore, SurfaceEnvironment,
    runtime::{BundleMountOptions, FretBundle, ModArchive},
};

// The frozen controller table calls the list, trigger and content Strip, Tab and Panel.
const HOST: &str = r#"@fret(1)
export component Card(){frame(key:"visual", bg:#ff0000) as export part content: Skin<Paint>}
export component Pane() wraps headless::Tabs::Panel {col(key:"panel",item_key:"a") @item_group {slot}}
component Inside() wraps headless::Tabs {
    tabs(key:"inner", default_value:"z", orientation:.vertical,activation:.automatic) {
        row @wire(headless::Tabs::Strip){row(key:"z", item_key:"z") @wire(headless::Tabs::Tab)}
        frame(key:"inner_panel", item_key:"z") @wire(headless::Tabs::Panel)
    }
}
component Outside(inout? selected:String) wraps headless::Tabs {
    tabs(key:"outer",value <=>? selected, default_value:"a", orientation:.horizontal, activation:.manual){
        row @wire(headless::Tabs::Strip) {
            row(key:"a",item_key:"a") @wire(headless::Tabs::Tab)
            row(key:"b",item_key:"b") @wire(headless::Tabs::Tab)
        }
        Pane(){ Card();Inside() }
        frame(key:"second",item_key:"b") @wire(headless::Tabs::Panel)
    }
}
component Popup() wraps headless::Menu {
    menu(key:"popup") {
        row(key:"delegated",display:.contents) @wire(headless::Menu::Trigger) {button(key:"button",value:"Open",w:80px,h:30px)}
        col(key:"menu_body",w:80px,h:30px) @wire(headless::Menu::Content)
    }
}
export component Main(){col{Outside();Popup()}}
"#;
fn packages(patch: &str) -> MemoryPackageFs {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[workspace]
members=['host','patch']
",
    );
    fs.insert_text(
        "host/fret.toml",
        "[package]
name='host'
version='1.0.0'
role='app'
entry='src/main.fret'
[exports]
'.'='src/main.fret'
",
    );
    fs.insert_text("host/src/main.fret", HOST);
    fs.insert_text(
        "patch/fret.toml",
        "[package]
name='patch'
version='1.0.0'
role='mod'
entry='src/main.fret'
[mod]
target='host'
target_version='>=1.0, <2.0'
",
    );
    fs.insert_text(
        "patch/src/main.fret",
        format!(
            "@fret(1)
{patch}"
        ),
    );
    fs
}
#[test]
fn nested_tabs_and_visual_mod() {
    let tags = CONTROL_TAGS.iter().map(|s| s.tag).collect::<Vec<_>>();
    let options = CompileOptions::default().with_pack_mod(true);
    let fs = packages(
        "@mod override Card {part content {bg:#0000ff;when .high_contrast {opacity:0.9;radius:12px} when .disabled {opacity:0.7;radius:6px} when .first_item {opacity:0.45;radius:2px}}}",
    );
    let result = compile_package_with_host_tags(&fs, "host", None, &Default::default(), &tags);
    let bundle = FretBundle::from_fretb(
        &result
            .fretb
            .unwrap_or_else(|| panic!("{:?}", result.diagnostics)),
        &options.mount_profile,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_tags(CONTROL_TAGS)
                .with(|o| o.package = Some("host")),
        )
        .unwrap();
    assert_eq!(bundle.wire_edges().len(), 1);
    let mut base = BaseRuntime::default();
    base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    let root = mount.root();
    let [outer, inner, panel, inner_panel, visual, button, b] = [
        "outer",
        "inner",
        "panel",
        "inner_panel",
        "visual",
        "button",
        "b",
    ]
    .map(|n| tree.find_by_key(root, n).unwrap_or_else(|| panic!("{n}")));
    assert_eq!(mount.wire_owner(panel), Some(outer));
    assert_eq!(mount.wire_owner(inner_panel), Some(inner));
    assert_eq!(mount.part(visual), Some("content"));
    assert_eq!(mount.controller_part(visual), None);
    assert!(base.part_owner(visual).is_none());
    assert_eq!(
        tree.control_semantics(button).and_then(|s| s.has_popup),
        Some(fret_core::semantics::HasPopup::Menu)
    );
    assert_eq!(
        mount
            .active_property(&store, outer, "orientation")
            .and_then(|x| x.as_str()),
        Some("horizontal")
    );
    assert_eq!(
        mount
            .active_property(&store, outer, "activation")
            .and_then(|x| x.as_str()),
        Some("manual")
    );
    for (key, expected) in [("activation", "automatic"), ("orientation", "vertical")] {
        assert_eq!(
            mount
                .active_property(&store, inner, key)
                .and_then(|v| v.as_str()),
            Some(expected)
        );
    }
    let control = base.control(outer).unwrap();
    assert_eq!(
        base.state(control)
            .unwrap()
            .controlled_value()
            .accepted
            .as_str(),
        Some("a")
    );
    let patch = compile_package_with_host_tags(&fs, "patch", None, &options, &tags);
    let archive = ModArchive::from_fretpak(
        &patch
            .fretpak
            .unwrap_or_else(|| panic!("{:?}", patch.diagnostics)),
        &options.mount_profile,
    )
    .unwrap();
    assert!(archive.bundle().wire_attachments().is_empty());
    mount.mount_mod(&archive, &mut tree, &mut store).unwrap();
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    assert_eq!(tree.style(visual).unwrap().background.b, 1.);
    assert_eq!(tree.style(visual).unwrap().opacity, 0.45);
    assert_eq!(tree.style(visual).unwrap().corners.top_left, 2.0);
    tree.set_pseudo_state(visual, fret_core::PseudoState::DISABLED, true);
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    assert_eq!(tree.style(visual).unwrap().opacity, 0.7);
    assert_eq!(tree.style(visual).unwrap().corners.top_left, 6.0);
    let mut environment = SurfaceEnvironment::new(ViewportMetrics::new([300., 200.]), 1., 1.);
    environment.high_contrast = true;
    mount.set_surface_environment(environment);
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    // High-contrast tier 3.3 beats disabled tier 3.2 on unprotected geometry, while post-Mod
    // accessibility enforcement restores App opacity under high contrast.
    assert_eq!(tree.style(visual).unwrap().corners.top_left, 12.0);
    assert_eq!(tree.style(visual).unwrap().opacity, 1.0);
    base.handle(
        &mut tree,
        &mut store,
        root,
        ControlInput::new(
            b,
            ChangeSource::Programmatic,
            SeatId::PRIMARY,
            ControlEvent::Activate,
        ),
    )
    .unwrap();
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    assert_eq!(
        base.state(control)
            .unwrap()
            .controlled_value()
            .accepted
            .as_str(),
        Some("b")
    );
    let [popup, content] = ["popup", "menu_body"].map(|k| tree.find_by_key(root, k).unwrap());
    let options_reload = BundleMountOptions::default()
        .with_tags(CONTROL_TAGS)
        .with(|o| o.package = Some("host"));
    base.reload_bundle(
        &mut tree,
        &mut store,
        &mut mount,
        &bundle,
        "Main",
        options_reload,
    )
    .unwrap();
    assert_eq!(mount.wire_owner(panel), Some(outer));
    assert_eq!(mount.wire_owner(inner_panel), Some(inner));
    assert_eq!(mount.wire_owner(content), Some(popup));
    assert_eq!(tree.layer_surface(content), None);
    tree.layout(LayoutPass::new(ViewportMetrics::new([300., 200.])));
    base.sync_layout(&mut tree);
    let bounds = tree.visual_bounds(button).unwrap();
    let point = [
        bounds.x + bounds.width * 0.5,
        bounds.y + bounds.height * 0.5,
    ];
    for phase in [
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        base.dispatch(
            &mut tree,
            &mut store,
            root,
            phase.at(PointerId::Mouse, point),
            Default::default(),
        );
        base.flush_bundle(&mut tree, &mut store, &mut mount)
            .unwrap();
    }
    assert_eq!(tree.layer_surface(content), Some(root));
}
#[test]
fn mod_cannot_attach_behavior_or_lexical_contexts() {
    let tags = CONTROL_TAGS.iter().map(|s| s.tag).collect::<Vec<_>>();
    for src in [
        "@mod override Card {part content {@wire(headless::Menu::Trigger)}}",
        "@mod override Card {part content {@state_scope(card)}}",
        "@mod override Card {part content {@theme(patch: {$ui.fg:#fff})}}",
        "skin S {@theme(apply:Dark,patch: {$ui.fg:#fff})}",
    ] {
        let rejected = compile_package_with_host_tags(
            &packages(src),
            "patch",
            None,
            &CompileOptions::default().with_pack_mod(true),
            &tags,
        );
        assert!(rejected.fretb.is_none() && rejected.fretpak.is_none());
        assert!(
            rejected
                .diagnostics
                .iter()
                .any(|d| matches!(d.code.as_str(), "E507" | "E610")),
            "{src} {:?}",
            rejected.diagnostics
        );
    }
}
