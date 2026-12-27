#![cfg(feature = "source")]
//! Source-to-mount stress traces for the ADR-0029 ROM contract.
use fret_core::{
    CornerRadiusMode, PseudoState as P, TextColorSpec, UiTree,
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::{
    DataStore, SurfaceEnvironment,
    runtime::{BundleMountOptions, FretBundle},
};
fn image(src: &str) -> FretBundle {
    FretBundle::compile_single_module(src).unwrap()
}

#[test]
fn strip() {
    let bundle = image(
        r#"@fret(1)
enum Tone { Quiet, Loud }
skin Plain {when .hover {bg:#ff0000}}
skin Chip(tone: Tone = .Quiet) {
    match tone { .Quiet => {bg: #ff0000}, .Loud => {bg: #0000ff} }
    when .first_item {radius_start: 8px}
    when .last_item {radius_end: 6px}
    when .high_contrast {opacity: 0.9}
    when .disabled && .focus_visible {opacity: 0.6}
    when .hover {opacity: 0.3} else when .pressed {opacity: 0.2} else {opacity: 0.8}
}
export component Main(){
    row &strip(radius:12px,pad:2px,skin:Plain) @item_group {
        frame &left(skin: Chip, size:48px, radius:.concentric){frame &nested(size:36px, radius:.parent_radius,bg:#00ff00)}
        frame &right(size:48px,skin: Chip(tone:.Loud)) {
            when .high_contrast {opacity:0.95}
            when .disabled && .focus_visible {opacity:0.65}
            when .hover {opacity: 0.4}
        }
    }
}"#,
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let [strip, left, right, nested] =
        ["strip", "left", "right", "nested"].map(|n| mount.named_node(n).unwrap());
    assert_eq!(tree.item_group_bounds(strip), Some((left, right)));
    tree.layout(LayoutPass::new(ViewportMetrics::new([400., 300.])));
    assert_eq!(tree.style(left).unwrap().background.r, 1.);
    assert_eq!(tree.style(right).unwrap().background.b, 1.);
    assert_eq!(
        tree.style(left).unwrap().logical_corners,
        [Some(8.), None, None, Some(8.)]
    );
    assert_eq!(
        tree.style(right).unwrap().logical_corners,
        [None, Some(6.), Some(6.), None]
    );
    assert_eq!(
        tree.style(left).unwrap().corner_radius_mode,
        CornerRadiusMode::Concentric
    );
    assert_eq!(
        tree.style(nested).unwrap().corner_radius_mode,
        CornerRadiusMode::ParentRadius
    );
    assert_eq!(tree.resolved_corners(left).top_left, 10.);
    assert_eq!(tree.resolved_corners(nested), tree.resolved_corners(left));
    assert_eq!(tree.resolved_corners(right).top_right, 6.);
    let mut toggle = |on| {
        tree.set_pseudo_state(left, P::HOVERED, on);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.style(left).unwrap().opacity,
            if on { 0.3 } else { 0.8 }
        );
    };
    toggle(true);
    toggle(false);
    assert_eq!(
        allocation_counter::measure(|| for i in 0..32 {
            toggle(i % 2 == 0)
        })
        .bytes_total,
        0
    );
    for (flags, opacity) in [
        (P::ACTIVE, 0.2),
        (P::HOVERED, 0.3),
        (P::DISABLED, 1.),
        (P::FOCUS_VISIBLE, 0.6),
    ] {
        tree.set_pseudo_state(left, flags, true);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.style(left).unwrap().opacity, opacity, "{flags:?}");
    }
    for (state, expected) in [
        (P::HOVERED, 0.4),
        (P::DISABLED, 1.),
        (P::FOCUS_VISIBLE, 0.65),
    ] {
        tree.set_pseudo_state(right, state, true);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.style(right).unwrap().opacity, expected);
    }
    let mut env = SurfaceEnvironment::new(ViewportMetrics::new([400., 300.]), 1., 1.);
    env.high_contrast = true;
    mount.set_surface_environment(env);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(left).unwrap().opacity, 0.9);
    assert_eq!(tree.style(right).unwrap().opacity, 0.95);
}

#[test]
fn watches() {
    let src = r#"@fret(1)
component Child(){frame &remote(key: "remote") {when scope::hover_card.hover {opacity: 0.3}}}
export component Main(){stack &card state_scope hover_card @portal_host(space: .local, clip: .panel, modal: .local) {
    frame &local {when &card.hover {opacity: 0.4}}
    frame &negative {when !&card.hover {opacity: 0.2}}
    Child()
}}"#;
    let bundle = image(src);
    assert_eq!(bundle.state_scopes().len(), 2);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let card = mount.named_node("card").unwrap();
    let local = mount.named_node("local").unwrap();
    let negative = mount.named_node("negative").unwrap();
    let remote = tree.find_by_key(mount.root(), "remote").unwrap();
    tree.set_pseudo_state(card, P::HOVERED, true);
    mount.flush(&mut tree, &mut store).unwrap();
    tree.set_pseudo_state(card, P::HOVERED, false);
    mount.flush(&mut tree, &mut store).unwrap();
    let alloc = allocation_counter::measure(|| {
        for i in 0..64 {
            let on = i % 2 == 0;
            tree.set_pseudo_state(card, P::HOVERED, on);
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(
                tree.style(local).unwrap().opacity,
                if on { 0.4 } else { 1. }
            );
            assert_eq!(
                tree.style(negative).unwrap().opacity,
                if on { 1. } else { 0.2 }
            );
            assert_eq!(
                tree.style(remote).unwrap().opacity,
                if on { 0.3 } else { 1. }
            );
        }
    });
    assert_eq!(alloc.bytes_total, 0);
    mount
        .reload(
            &bundle,
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default(),
        )
        .unwrap();
    assert_eq!(mount.named_node("local"), Some(local));
    let error = FretBundle::compile_single_module(
        &src.replace("frame &local {", "frame &local @portal(to: &card) {"),
    )
    .unwrap_err();
    assert!(format!("{error:?}").contains("E310"), "{error:?}");
}
#[test]
fn patch() {
    let bundle = image(
        r#"@fret(1)
tokens Palette as ui { accent: Color = #ff0000; gap: Length = 5dp }
export component Main(){ col {
    frame &a(bg:$ui.accent) @theme(patch: {$ui.accent:#0000ff, $ui.gap: 3dp})
    frame &b(bg:$ui.accent) @theme(patch: {$ui.gap: 3dp, $ui.accent:#0000ff})
}}"#,
    );
    assert_eq!(bundle.theme_patches().len(), 1);
    assert_eq!(bundle.theme_patches()[0].diff_mask, 7);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let [a, b] = ["a", "b"].map(|n| mount.named_node(n).unwrap());
    assert_eq!(mount.theme_patch_id(a).unwrap().raw(), 1);
    assert_eq!(mount.theme_patch_id(a), mount.theme_patch_id(b));
    assert_eq!(tree.style(b).unwrap().background.b, 1.);
}
#[test]
fn slot_firewall_and_portal_reset() {
    use fret_core::semantics::SemanticsFlags;
    let src = r#"@fret(1)
tokens Ink { foreground: Color = #000000 }
theme baseline for Ink { foreground = #ff0000 }
extern readonly pin: Secret<String> = "pin"
component Badge(){col(key:"surface",color:#ffffff) {slot public;slot private}}
export component Main(){
    col &base(color:$Ink.foreground) @theme(apply:baseline) @portal_host(space:.local,clip:.panel,modal:.local) {
        row &opener(w:10px,h:10px)
        Badge(){
            fill public {
                text &tip("Tip",color:.inherit)
                text &clear("Clear",color:.transparent)
                frame &portal(w:100px,h:20px) @portal(to:&base) @anchor_to(&opener,placement:.bottom_start) {
                    text &reset("Reset",color:.inherit)
                }
            }
            fill private {text &secret(pin,w:100px,h:20px)}
        }
    }
}"#;
    let bundle = image(src);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("pin");
    assert!(store.set(path, "1234".into()));
    assert!(store.set_privacy(path, fret_data::PathPrivacy::Secret));
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[path]),
        )
        .unwrap();
    let [base, tip, clear, reset, secret] =
        ["base", "tip", "clear", "reset", "secret"].map(|n| mount.named_node(n).unwrap());
    let surface = tree.find_by_key(mount.root(), "surface").unwrap();
    assert_eq!(tree.node_text_color_spec(tip), TextColorSpec::Inherit);
    assert_eq!(
        tree.node_typography_ink(tip),
        tree.node_typography_ink(surface)
    );
    assert_ne!(
        tree.node_typography_ink(tip),
        tree.node_typography_ink(base)
    );
    let portal = mount.named_node("portal").unwrap();
    assert_eq!(tree.portal_host(portal).unwrap().panel(), base);
    assert_eq!(tree.node_foreground(tip).g, 1.);
    assert_eq!(tree.node_foreground(reset).g, 0.);
    assert_eq!(tree.node_foreground(reset).r, 1.);
    assert_eq!(
        tree.node_typography_ink(reset),
        tree.node_typography_ink(base)
    );
    assert_eq!(tree.node_text_color_spec(clear), TextColorSpec::Transparent);
    assert!(
        tree.semantic_node(secret)
            .unwrap()
            .flags
            .contains(SemanticsFlags::SECRET)
    );
    assert!(
        !tree
            .semantic_node(tip)
            .unwrap()
            .flags
            .contains(SemanticsFlags::SECRET)
    );
    let leak = src.replace(
        "text &secret(pin,w:100px,h:20px)",
        "if pin == \"1234\" {row}",
    );
    let err = FretBundle::compile_single_module(&leak).unwrap_err();
    assert!(format!("{err:?}").contains("E501"));
}
#[test]
fn relay_and_local_state_survive_reload() {
    let src = r#"@fret(1)
component Editor(inout? relay: String, inout draft: String = state("Initial")) {
    col {
        text_input(key:"relay", value <=>? relay)
        text_input(key:"editor", value <=>? draft)
        text(draft,key:"preview")
    }
}
export component Main(){Editor &editor()}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = image(src)
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let [relay, editor, preview] =
        ["relay", "editor", "preview"].map(|n| tree.find_by_key(mount.root(), n).unwrap());
    assert!(mount.node_write_binding(relay, "value").is_none());
    let path = mount.node_write_binding(editor, "value").unwrap().path;
    assert_eq!(tree.text_content(preview).unwrap().as_str(), "Initial");
    assert!(store.set(path, "Edited".into()));
    mount.flush(&mut tree, &mut store).unwrap();
    mount
        .reload(
            &image(&src.replace("Initial", "Reset")),
            "Main",
            &mut tree,
            &mut store,
            Default::default(),
        )
        .unwrap();
    assert_eq!(
        mount.node_write_binding(editor, "value").unwrap().path,
        path
    );
    assert_eq!(tree.text_content(preview).unwrap().as_str(), "Edited");
}
#[test]
fn partitioned_props() {
    let bundle = image(
        r#"@fret(1)
component Panel(pad:Length,...root:Props<Layout,Paint,Typography,A11y>){
    col(key:"box",...root<Layout - pad,Paint>){row(key:"label",pad:pad,...root<Typography,A11y>)}
}
export component Main(){Panel(pad:8px,w:150px,bg:#ff0000,color:#0000ff,a11y_label:"Label")}"#,
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let [outer, inner] = ["box", "label"].map(|n| tree.find_by_key(mount.root(), n).unwrap());
    assert_eq!(tree.style(outer).unwrap().background.r, 1.);
    assert_eq!(tree.style(inner).unwrap().background.a, 0.);
    assert_ne!(
        tree.node_typography_ink(inner),
        tree.node_typography_ink(outer)
    );
    assert_ne!(
        tree.style(outer).unwrap().padding,
        tree.style(inner).unwrap().padding
    );
}
#[test]
fn branch_relays() {
    let src = r#"@fret(1)
component A(){event edit();col {button(key:"tap"){on click => emit self::edit()};slot;slot label}}
component B(){event change();col {button(key:"tap"){on click => emit self::change()};slot;slot title}}
component Wrap(flag:Bool){
    if flag {A(){export slot;export slot {caption=label};export on changed=edit}}
    else {B(){export slot;export slot {caption=title};export on changed=change}}
}
export component Main(){
    state clicked:Bool=false
    col {Wrap(flag:true){fill {text("body",key:"body")};fill caption {text("title",key:"title")};on changed => set clicked = true};text &status(clicked ? "yes" : "no")}
}"#;
    for source in [src.to_owned(), src.replace("flag:true", "flag:false")] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = image(&source)
            .mount("Main", &mut tree, &mut store, Default::default())
            .unwrap();
        for key in ["body", "title"] {
            assert!(tree.find_by_key(mount.root(), key).is_some(), "{key}");
        }
        let tap = tree.find_by_key(mount.root(), "tap").unwrap();
        assert!(tree.trigger(
            tap,
            &fret_core::EventKind::Click,
            fret_core::ChangeSource::Programmatic
        ));
        store.publish_frame(&mut tree, []).unwrap();
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.text_content(mount.named_node("status").unwrap())
                .unwrap()
                .as_str(),
            "yes"
        );
    }
}

#[test]
fn nested_theme_patch_references_share_one_context() {
    use fret_loader::ThemePatchValueKind;
    let bundle = image(
        r#"@fret(1)
tokens Ui as ui { text { fg: Color = #fff; dim: Color = #000 } }
export component Main(){col {
    row &a(bg:$ui.text.dim) @theme(patch: {text {fg:.transparent, dim:$ui.text.fg}})
    row &b(bg:$ui.text.dim) @theme(patch: {$ui.text.dim:$ui.text.fg, $ui.text.fg:.transparent})
}}"#,
    );
    assert_eq!(bundle.theme_patches().len(), 1);
    let context = bundle.theme_patches()[0];
    assert_eq!(context.diff_mask, fret_loader::THEME_PATCH_DIFF_PAINT);
    let entries = bundle
        .theme_patch(fret_loader::ThemeContextId::new(1))
        .unwrap();
    assert_eq!(entries.len(), 2);
    assert!(
        entries
            .iter()
            .any(|e| e.value_kind == ThemePatchValueKind::StaticUserTokenRef)
    );
    assert!(
        entries
            .iter()
            .any(|e| e.value_kind == ThemePatchValueKind::StaticInkSlot
                && e.payload[0] == fret_loader::INK_SENTINEL_TRANSPARENT)
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    for name in ["a", "b"] {
        let node = mount.named_node(name).unwrap();
        assert_eq!(tree.style(node).unwrap().background.r, 1.);
    }
}
