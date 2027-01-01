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
    let corners = tree.resolved_corners(left);
    assert_eq!(
        [
            corners.top_left,
            corners.bottom_left,
            corners.top_right,
            corners.bottom_right
        ],
        [8., 8., 10., 10.]
    );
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
        (P::DISABLED, 0.8),
        (P::FOCUS_VISIBLE, 0.6),
    ] {
        tree.set_pseudo_state(left, flags, true);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.style(left).unwrap().opacity, opacity, "{flags:?}");
    }
    for (state, expected) in [
        (P::HOVERED, 0.4),
        (P::DISABLED, 0.8),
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
export component Main(){stack &card @state_scope(hover_card) @portal_host(space: .local, clip: .panel, modal: .local) {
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
extern readonly pin: String = "pin"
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
            fill private {text_input &secret(value:pin,secret:true,w:100px,h:20px)}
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
    let path = mount.node_write_binding(editor, "value").unwrap().path();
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
        mount.node_write_binding(editor, "value").unwrap().path(),
        path
    );
    assert_eq!(tree.text_content(preview).unwrap().as_str(), "Edited");
}

#[test]
fn optional_provider_shares_omitted_local_backing_across_relays() {
    let src = r#"@fret(1)
context editor_value: String = "Absent"
context forwarded: String = "Missing"
component Editor() {
    consume inout editor_value as value
    col {
        text_input(key: "child", value <=>? value)
        text(value, key: "preview")
        text(is_provided(value) ? "yes" : "no", key: "present")
    }
}
component Relay() {
    consume inout forwarded as incoming
    provide editor_value <=>? incoming
    Editor()
}
component Parent(inout draft: String = state("Initial")) {
    provide CHANNEL <=>? draft
    col {
        text_input(key: "parent", value <=>? draft)
        text(draft, key: "original")
        text(is_provided(draft) ? "yes" : "no", key: "controlled")
        CHILD()
    }
}
export component Main() { Parent() }
"#;
    for (channel, child) in [("editor_value", "Editor"), ("forwarded", "Relay")] {
        let source = src.replace("CHANNEL", channel).replace("CHILD", child);
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = image(&source)
            .mount("Main", &mut tree, &mut store, Default::default())
            .unwrap();
        let [parent, child, original, preview, controlled, present] = [
            "parent",
            "child",
            "original",
            "preview",
            "controlled",
            "present",
        ]
        .map(|key| tree.find_by_key(mount.root(), key).unwrap());
        assert_eq!(tree.text_content(controlled).unwrap().as_str(), "no");
        assert_eq!(tree.text_content(present).unwrap().as_str(), "yes");
        assert_eq!(tree.text_content(preview).unwrap().as_str(), "Initial");
        let [local, relayed] =
            [parent, child].map(|node| mount.node_write_binding(node, "value").unwrap().path());
        assert_eq!(local, relayed);
        for (path, value) in [(relayed, "Child edit"), (local, "Parent edit")] {
            assert!(store.set(path, value.into()));
            mount.flush(&mut tree, &mut store).unwrap();
            for node in [original, preview] {
                assert_eq!(tree.text_content(node).unwrap().as_str(), value);
            }
        }
    }
}

#[test]
fn optional_provider_distinguishes_supplied_null_readonly_terminal_and_absence() {
    let src = r#"@fret(1)
context editor_value: String? = "Absent"
component Editor() {
    consume inout editor_value as value
    col {
        text_input(key: "child", value <=>? value)
        text(value ?? "Null", key: "preview")
        text(is_provided(value) ? "yes" : "no", key: "present")
    }
}
component Parent(inout draft: String? = state("Initial")) {
    provide editor_value <=>? draft
    Editor()
}
component Forward(inout? input: String?) {
    Parent(draft <=>? input ?? "Readonly")
}
export component Main(inout? relay: String?) {
    state source: String? = null
    col {
        text_input &original(value <=> source)
        CASE
    }
}
"#;
    for (body, expected, supplied, writable) in [
        ("Parent(draft <=> source)", "Null", "yes", true),
        ("Forward(input <=> source)", "Null", "yes", true),
        ("Forward()", "Readonly", "yes", false),
        (
            r#"provide editor_value <=>? "Terminal"; Editor()"#,
            "Terminal",
            "yes",
            false,
        ),
        (
            "provide editor_value <=>? relay; Editor()",
            "Absent",
            "no",
            false,
        ),
    ] {
        let source = src.replace("CASE", body);
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = image(&source)
            .mount("Main", &mut tree, &mut store, Default::default())
            .unwrap();
        let [child, preview, present] =
            ["child", "preview", "present"].map(|key| tree.find_by_key(mount.root(), key).unwrap());
        assert_eq!(
            tree.text_content(present).unwrap().as_str(),
            supplied,
            "{body}"
        );
        assert_eq!(tree.text_content(preview).unwrap().as_str(), expected);
        let binding = mount.node_write_binding(child, "value");
        if writable {
            let path = binding.unwrap().path();
            assert_eq!(
                path,
                mount
                    .node_write_binding(mount.named_node("original").unwrap(), "value")
                    .unwrap()
                    .path()
            );
            assert!(store.set(path, "Edited".into()));
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(tree.text_content(preview).unwrap().as_str(), "Edited");
        } else {
            assert!(binding.is_none());
        }
    }
}

#[test]
fn partitioned_props() {
    let bundle = image(
        r#"@fret(1)
component Panel(pad:Length,...root:Props<Layout - pad,Paint,Typography,A11y>){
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

#[test]
fn independent_watch_slots_and_effective_else_guards() {
    let b = image(
        r#"@fret(1)
export component Main(){col &a {row &b {
 frame &mixed {when &a.hover && !.hover {opacity:0.1} else when &b.hover {opacity:0.2} else {opacity:0.3}}
 frame &both {when &b.hover && &a.hover {opacity:0.4}}
 frame &own {when &a.hover && .hover {opacity:0.5}}
 frame &disabled {when &a.disabled {opacity:0.6}}
}}}"#,
    );
    let (mut t, mut s) = (UiTree::new(), DataStore::new());
    let mut m = b.mount("Main", &mut t, &mut s, Default::default()).unwrap();
    let [a, b, mixed, both, own, disabled] =
        ["a", "b", "mixed", "both", "own", "disabled"].map(|n| m.named_node(n).unwrap());
    let mut step = |i: u8| {
        let (x, y, z) = (i & 1 != 0, i & 2 != 0, i & 4 != 0);
        for (id, on) in [(a, x), (b, y), (mixed, z), (own, z)] {
            t.set_pseudo_state(id, P::HOVERED, on);
        }
        m.flush(&mut t, &mut s).unwrap();
        assert_eq!(
            t.style(mixed).unwrap().opacity,
            if x && !z {
                0.1
            } else if y {
                0.2
            } else {
                0.3
            }
        );
        assert_eq!(
            t.style(both).unwrap().opacity,
            if x && y { 0.4 } else { 1. }
        );
        assert_eq!(t.style(own).unwrap().opacity, if x && z { 0.5 } else { 1. });
    };
    for i in 0..8 {
        step(i);
    }
    assert_eq!(
        allocation_counter::measure(|| for i in 0..32 {
            step(i)
        })
        .bytes_total,
        0
    );
    t.set_pseudo_state(a, P::DISABLED, true);
    m.flush(&mut t, &mut s).unwrap();
    assert_eq!(t.style(disabled).unwrap().opacity, 0.6);
}
#[test]
fn skinless_canonical_states_and_local_direction() {
    let b = image(
        r#"@fret(1)
export component Main(){col {
 frame &focus {when .focus_within {opacity:0.1} button &child(focusable:true)}
 frame &exit {when .exiting {opacity:0.2}}
 frame &active {when .active {opacity:0.3}}
 frame &rtl(direction:.rtl) {when .rtl {opacity:0.4}}
}}"#,
    );
    let (mut t, mut s) = (UiTree::new(), DataStore::new());
    let mut m = b.mount("Main", &mut t, &mut s, Default::default()).unwrap();
    for (n, flag, expected) in [
        ("focus", P::FOCUS_WITHIN, 0.1),
        ("exit", P::EXITING, 0.2),
        ("active", P::ENGAGED, 0.3),
        ("rtl", P::DISABLED, 0.4),
    ] {
        let id = m.named_node(n).unwrap();
        if flag == P::EXITING {
            assert!(m.force_pseudo(&mut t, &s, id, Some(flag)).unwrap());
        } else if flag == P::FOCUS_WITHIN {
            assert!(t.set_focus_in(m.root(), m.named_node("child").unwrap()));
        } else {
            t.set_pseudo_state(id, flag, true);
        }
        m.flush(&mut t, &mut s).unwrap();
        assert_eq!(t.style(id).unwrap().opacity, expected, "{n}");
    }
}
#[test]
fn nested_response_and_disabled_ladders() {
    let b = image(
        r#"@fret(1)
enum Mode { active, idle }
skin S {when .disabled {when .focus_visible {opacity:0.6}} when .high_contrast {when .hover {opacity:0.8}}}
export component Main(mode:Mode=.active){col {
 frame &skin(skin:S)
 frame &nested {when .disabled {when .focus_visible {opacity:0.6}} when .high_contrast && .hover {opacity:0.8}}
 frame &ladder {when .hover {opacity:0.1} else when .disabled {opacity:0.2} else {opacity:0.3}}
 frame &variant {when mode == .active {opacity:0.4}}
}}"#,
    );
    let (mut t, mut s) = (UiTree::new(), DataStore::new());
    let mut m = b.mount("Main", &mut t, &mut s, Default::default()).unwrap();
    let mut env = SurfaceEnvironment::new(ViewportMetrics::new([300., 200.]), 1., 1.);
    env.high_contrast = true;
    m.set_surface_environment(env);
    for (n, expected) in [
        ("skin", 0.6),
        ("nested", 0.6),
        ("ladder", 0.2),
        ("variant", 0.4),
    ] {
        let id = m.named_node(n).unwrap();
        for p in [P::HOVERED, P::DISABLED, P::FOCUS_VISIBLE] {
            t.set_pseudo_state(id, p, true);
        }
        m.flush(&mut t, &mut s).unwrap();
        assert_eq!(t.style(id).unwrap().opacity, expected, "{n}");
    }
}

#[test]
fn caller_and_dynamic_skin_cascade_by_response_tier() {
    let bundle = image(
        r#"@fret(1)
skin Dynamic {
    when .high_contrast { opacity: 0.8 }
    when .disabled { opacity: 0.6 }
    when .hover { opacity: 0.4 }
}
component Card(){frame(key:"card") as export part surface: Skin<Paint>}
export component Main(){col {
    Card() {override part surface {
        when .high_contrast {opacity:0.8}
        when .disabled {opacity:0.6}
        when .hover {opacity:0.4}
    }}
    frame &dynamic(direction:.rtl) {when .rtl {skin: Dynamic}}
}}"#,
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let card = tree.find_by_key(mount.root(), "card").unwrap();
    let dynamic = mount.named_node("dynamic").unwrap();
    let mut env = SurfaceEnvironment::new(ViewportMetrics::new([300., 200.]), 1., 1.);
    for (contrast, disabled, opacity) in
        [(false, false, 0.4), (false, true, 0.6), (true, true, 0.8)]
    {
        env.high_contrast = contrast;
        mount.set_surface_environment(env);
        for node in [card, dynamic] {
            tree.set_pseudo_state(node, P::HOVERED, true);
            tree.set_pseudo_state(node, P::DISABLED, disabled);
        }
        mount.flush(&mut tree, &mut store).unwrap();
        for node in [card, dynamic] {
            assert_eq!(tree.style(node).unwrap().opacity, opacity);
        }
    }
}

#[test]
fn patch_ink_and_enclosing_tokens() {
    let b = image(
        r#"@fret(1)
tokens Palette as ui {fg:Color=#ff0000; other:Color=#000000; amount:Ratio=100%}
theme Dark for Palette {fg=#0000ff}
export component Main(){col &parent(color:#00ff00) @theme(apply:Dark) {
 frame &copy(bg:$ui.other,opacity:$ui.amount) @theme(patch: {$ui.other:$ui.fg,$ui.amount:50%})
 frame &clear(bg:$ui.fg) @theme(patch: {$ui.fg:.transparent})
 text &label("label",color:$ui.fg) @theme(patch: {$ui.fg:.inherit})
 icon &glyph(path:"M0 0 L1 1",fill:.inherit)
}}"#,
    );
    let (mut t, mut s) = (UiTree::new(), DataStore::new());
    let m = b.mount("Main", &mut t, &mut s, Default::default()).unwrap();
    let [copy, clear, label, glyph] =
        ["copy", "clear", "label", "glyph"].map(|n| m.named_node(n).unwrap());
    assert_eq!(t.style(copy).unwrap().opacity, 0.5);
    assert_eq!(t.style(copy).unwrap().background.b, 1.);
    assert_eq!(
        t.style(clear).unwrap().background,
        fret_render::Color::TRANSPARENT
    );
    let parent = m.named_node("parent").unwrap();
    assert!(t.node_typography_ink(parent).is_some());
    for node in [glyph, label] {
        assert_eq!(t.node_text_color_spec(node), TextColorSpec::Inherit);
        assert_eq!(t.node_typography_ink(node), t.node_typography_ink(parent));
    }
}
#[test]
fn missing_required_entry_and_nullable_local_reload() {
    let (mut t, mut s) = (UiTree::new(), DataStore::new());
    let b = image("@fret(1)\nexport component Main(inout x:Bool){row}");
    let err = b
        .mount("Main", &mut t, &mut s, Default::default())
        .err()
        .unwrap();
    assert!(format!("{err:?}").contains("MissingRequired"), "{err:?}");
    let src = r#"@fret(1)
export component Main(inout draft:String?=state(null)){text &label(draft ?? "empty")}"#;
    let mut m = image(src)
        .mount("Main", &mut t, &mut s, Default::default())
        .unwrap();
    let label = m.named_node("label").unwrap();
    assert_eq!(t.text_content(label).unwrap().as_str(), "empty");
    m.reload(
        &image(&src.replace("state(null)", r#"state("Reset")"#)),
        "Main",
        &mut t,
        &mut s,
        Default::default(),
    )
    .unwrap();
    assert_eq!(t.text_content(label).unwrap().as_str(), "empty");
}
#[test]
fn nominal_providers_shadow_and_restore() {
    let b = image(
        r#"@fret(1)
component Child(id:String){frame(key:id){when scope::card.hover {opacity:0.3}}}
component B(){col(key:"b") @state_scope(card) {Child(id:"in_b")}}
component A(){col(key:"a") @state_scope(card) {Child(id:"before");B();Child(id:"after")}}
export component Main(){col {A();col(key:"other") @state_scope(card) {Child(id:"sibling")}}}"#,
    );
    let (mut t, mut s) = (UiTree::new(), DataStore::new());
    let mut m = b.mount("Main", &mut t, &mut s, Default::default()).unwrap();
    let [a, b, c, before, inside, after, sibling] =
        ["a", "b", "other", "before", "in_b", "after", "sibling"]
            .map(|k| t.find_by_key(m.root(), k).unwrap());
    for anchor in [a, b, c] {
        t.set_pseudo_state(anchor, P::HOVERED, true);
        m.flush(&mut t, &mut s).unwrap();
        for (id, owner) in [(before, a), (inside, b), (after, a), (sibling, c)] {
            assert_eq!(
                t.style(id).unwrap().opacity,
                if owner == anchor { 0.3 } else { 1. }
            );
        }
        t.set_pseudo_state(anchor, P::HOVERED, false);
    }
}

#[test]
fn dependency_patch_asset_ids_follow_pruning() {
    use fret_compiler::{MemoryPackageFs, compile_package};
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("dep/fret.toml", "[package]\nname='dep'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/lib.fret'\n[assets]\ninclude=['assets/*.svg']\n");
    for (i, name) in ["a-unused", "base", "first", "second", "third"]
        .iter()
        .enumerate()
    {
        fs.insert_text(
            format!("dep/assets/{name}.svg"),
            format!(r#"<svg width="{}" height="8"/>"#, i + 8),
        );
    }
    fs.insert_text(
        "dep/src/lib.fret",
        r#"@fret(1)
export tokens Icons as icons {mark:AssetRef<Icon> = "assets/base.svg"}
export component Demo(){col {
    icon($icons.mark) @theme(patch: {$icons.mark:"assets/first.svg"})
    icon($icons.mark) @theme(patch: {$icons.mark:"assets/second.svg"})
    icon($icons.mark) @theme(patch: {$icons.mark:"assets/third.svg"})
}}"#,
    );
    fs.insert_text("app/fret.toml","[package]\nname='app'\nversion='1.0.0'\nrole='app'\nentry='src/main.fret'\n[dependencies]\ndep={path='../dep'}\n");
    fs.insert_text(
        "app/src/main.fret",
        r#"@fret(1)
import { Demo } from "dep"
export component Main(){Demo()}"#,
    );
    let result = compile_package(&fs, "app", None, &Default::default());
    let bytes = result
        .fretb
        .unwrap_or_else(|| panic!("{:?}", result.diagnostics));
    let b = FretBundle::from_fretb(&bytes, &Default::default()).unwrap();
    assert_eq!(b.asset_count(), 4);
    let mut paths = b
        .theme_patches()
        .iter()
        .map(|ctx| {
            let [entry] = b.theme_patch(ctx.context_id).unwrap() else {
                panic!("single override expected")
            };
            let asset = b.asset(entry.payload[0]).unwrap();
            b.string(asset.path_id())
                .unwrap()
                .rsplit('/')
                .next()
                .unwrap()
        })
        .collect::<Vec<_>>();
    paths.sort_unstable();
    assert_eq!(paths, ["first.svg", "second.svg", "third.svg"]);
    b.mount(
        "Main",
        &mut UiTree::new(),
        &mut DataStore::new(),
        Default::default(),
    )
    .unwrap();
}
#[test]
fn split_root_distributes_atomic_fields_once() {
    let b = image(
        r#"@fret(1)
component Panel(...root:Props<Layout,Paint,A11y>){col(key:"outer",...root<Layout>){row(key:"inner",...root<Paint,A11y>)}}
export component Main(){Panel(border:{width:3px,color:#ff0000},radius_start:7px,test_id:"content")}"#,
    );
    let (mut t, mut s) = (UiTree::new(), DataStore::new());
    let m = b.mount("Main", &mut t, &mut s, Default::default()).unwrap();
    let [outer, inner] = ["outer", "inner"].map(|k| t.find_by_key(m.root(), k).unwrap());
    assert_eq!(t.style(outer).unwrap().border_width, 3.);
    assert_eq!(t.style(outer).unwrap().border_color.a, 0.);
    assert_eq!(t.style(inner).unwrap().border_width, 0.);
    assert_eq!(t.style(inner).unwrap().border_color.r, 1.);
    assert_eq!(
        t.style(inner).unwrap().logical_corners,
        [Some(7.), None, None, Some(7.)]
    );
    assert_eq!(
        t.authored_semantics(inner).unwrap().test_id.as_deref(),
        Some("content")
    );
    assert!(
        t.authored_semantics(outer)
            .is_none_or(|s| s.test_id.is_none())
    );
}
#[test]
fn standalone_portal_precedes_scope_consumers() {
    let b = image(
        r#"@fret(1)
export component Main(){col &host @portal_host(space:.local,clip:.panel,modal:.local){
  button &source
  frame &panel @state_scope(local) @anchor_to(&source,placement:.bottom_start) {
    @portal(to:&host)
    frame &target {when &panel.hover && scope::local.hover {opacity:0.25}}
  }
}}"#,
    );
    let (mut t, mut s) = (UiTree::new(), DataStore::new());
    let mut m = b.mount("Main", &mut t, &mut s, Default::default()).unwrap();
    let [host, panel, target] = ["host", "panel", "target"].map(|k| m.named_node(k).unwrap());
    assert_eq!(t.portal_host(panel).unwrap().panel(), host);
    t.set_pseudo_state(panel, P::HOVERED, true);
    m.flush(&mut t, &mut s).unwrap();
    assert_eq!(t.style(target).unwrap().opacity, 0.25);
}

#[test]
fn text_decoration_inherits_from_container_skin_and_stops_at_typography_boundary() {
    use fret_core::layout::{LayoutPass, ViewportMetrics};
    use fret_core::paint::{PaintCache, extract_draw_list};
    use fret_core::text::{TextDecorationLine, TextDecorationStyle, TextLayoutCache};
    use fret_render::{Color, DrawCmd, DrawList};

    let b = image(
        r#"@fret(1)
skin LinkSkin {
    text_decoration: .underline
    text_decoration_style: .wavy
    text_decoration_color: #ff0000
    text_decoration_thickness: 2dp
    text_underline_offset: 3dp
}
export component Main() {
    col(w: 240dp, h: 120dp) {
        row(skin: LinkSkin) {
            text &inherited("Underlined")
            text &cleared("Plain", text_decoration: .none)
            row(typography_boundary: .reset) {
                text &reset("Reset")
            }
        }
    }
}"#,
    );
    let (mut t, mut s) = (UiTree::new(), DataStore::new());
    let m = b.mount("Main", &mut t, &mut s, Default::default()).unwrap();
    let [inherited, cleared, reset] =
        ["inherited", "cleared", "reset"].map(|k| m.named_node(k).unwrap());
    const FONT: &[u8] = include_bytes!("../../../registries/fret-ui-app/fonts/InterVariable.ttf");
    let make_cache = || {
        let mut cache = TextLayoutCache::new();
        assert_eq!(cache.register_font_bytes(FONT), 1);
        cache
    };
    let mut text_cache = make_cache();
    t.layout(LayoutPass::new(ViewportMetrics::new([240.0, 120.0])).with_text(&mut text_cache, 1.0));
    let mut list = DrawList::new();
    extract_draw_list(
        &t,
        m.root(),
        &mut text_cache,
        &mut PaintCache::default(),
        1.0,
        &mut list,
    );
    let red = Color::from_srgb8(255, 0, 0, 255);
    let has_red_quad = |dl: &DrawList| {
        dl.commands().iter().any(|cmd| {
            matches!(
                cmd,
                DrawCmd::SdfQuad { fill, .. } if *fill == red
            )
        })
    };
    assert!(
        has_red_quad(&list),
        "inherited text_decoration_color must emit decoration geometry in draw list"
    );
    assert!(
        t.text_style(inherited)
            .is_none_or(|st| st.decoration.line.is_empty()),
        "container inheritance must not mutate child node's authored TextStyle directly"
    );
    let inherited_dec = {
        let mut cache = make_cache();
        t.layout(LayoutPass::new(ViewportMetrics::new([240.0, 120.0])).with_text(&mut cache, 1.0));
        // Verify cleared and reset leaves do not carry underline quads when isolated.
        let mut sub_cleared = DrawList::new();
        extract_draw_list(
            &t,
            cleared,
            &mut cache,
            &mut PaintCache::default(),
            1.0,
            &mut sub_cleared,
        );
        let mut sub_reset = DrawList::new();
        extract_draw_list(
            &t,
            reset,
            &mut cache,
            &mut PaintCache::default(),
            1.0,
            &mut sub_reset,
        );
        (has_red_quad(&sub_cleared), has_red_quad(&sub_reset))
    };
    assert_eq!(
        inherited_dec,
        (false, false),
        "text_decoration: .none and typography_boundary: .reset must suppress inherited underlines"
    );
    let _ = (TextDecorationLine::UNDERLINE, TextDecorationStyle::Wavy);
}

#[test]
fn has_slot_tracks_named_default_empty_and_relayed_fills() {
    let b = image(
        r#"@fret(1)
component Frame() {
    col {
        text(has_slot() ? "body:yes" : "body:no", key: "body")
        text(has_slot(footer) ? "footer:yes" : "footer:no", key: "footer")
        if has_slot(footer) {
            row(key: "footer-wrap") { slot footer }
        }
        slot
    }
}
component RelayCard() {
    Frame() {
        fill footer => slot footer
        slot
    }
}
component FallbackCard() {
    Frame() {
        fill footer => slot footer { text("default-footer") }
    }
}
component ExportDefaultCard() {
    Frame() {
        export slot
    }
}
component EmptyFallbackRelay() {
    Frame() {
        fill footer => slot footer {}
    }
}
export component Main() {
    col {
        col(key: "direct-empty") { Frame() {} }
        col(key: "direct-empty-fill") { Frame() { fill footer {} } }
        col(key: "direct-let-only") { Frame() { fill footer { let unused = 1 } } }
        col(key: "direct-explicit-default") { Frame() { fill { text("explicit") } } }
        col(key: "direct-filled") {
            Frame() {
                fill footer { text("ok") }
                text("hi")
            }
        }
        col(key: "relay-empty") { RelayCard() }
        col(key: "relay-filled") {
            RelayCard() {
                fill footer { text("relayed-footer") }
                text("relayed-body")
            }
        }
        col(key: "export-default-empty") { ExportDefaultCard() }
        col(key: "export-default-filled") { ExportDefaultCard() { text("forwarded") } }
        col(key: "empty-fallback-relay") { EmptyFallbackRelay() }
        col(key: "fallback-card") { FallbackCard() }
    }
}"#,
    );
    let (mut t, mut s) = (UiTree::new(), DataStore::new());
    let m = b.mount("Main", &mut t, &mut s, Default::default()).unwrap();
    let label = |group: &str, key: &str| {
        let root = t.find_by_key(m.root(), group).unwrap();
        let node = t.find_by_key(root, key).unwrap();
        match t.text_content(node).unwrap() {
            fret_core::text::TextContent::Plain(text) => text.to_owned(),
            other => panic!("expected plain text, got {other:?}"),
        }
    };
    assert_eq!(label("direct-empty", "body"), "body:no");
    assert_eq!(label("direct-empty", "footer"), "footer:no");
    assert_eq!(label("direct-empty-fill", "footer"), "footer:no");
    assert_eq!(label("direct-let-only", "footer"), "footer:no");
    assert_eq!(label("direct-explicit-default", "body"), "body:yes");
    assert_eq!(label("direct-filled", "body"), "body:yes");
    assert_eq!(label("direct-filled", "footer"), "footer:yes");
    let direct_filled = t.find_by_key(m.root(), "direct-filled").unwrap();
    assert!(t.find_by_key(direct_filled, "footer-wrap").is_some());
    assert_eq!(label("relay-empty", "body"), "body:no");
    assert_eq!(label("relay-empty", "footer"), "footer:no");
    assert_eq!(label("relay-filled", "body"), "body:yes");
    assert_eq!(label("relay-filled", "footer"), "footer:yes");
    assert_eq!(label("export-default-empty", "body"), "body:no");
    assert_eq!(label("export-default-filled", "body"), "body:yes");
    assert_eq!(label("empty-fallback-relay", "footer"), "footer:no");
    assert_eq!(label("fallback-card", "footer"), "footer:yes");
}

#[test]
fn watched_pseudo_projects_controller_state_attributes_with_zero_steady_alloc() {
    let bundle = image(
        r#"@fret(1)
component Child() {
    frame &remote(key: "remote") {
        when scope::capture.active { opacity: 0.3 }
        when scope::capture.invalid { opacity: 0.6 }
    }
}
export component Main() {
    stack &host @state_scope(capture) {
        frame &local {
            when &host.active { opacity: 0.4 }
            when &host.dragging { opacity: 0.5 }
            when &host.drag_over { opacity: 0.7 }
        }
        frame &negated {
            when !&host.active { opacity: 0.2 }
        }
        Child()
    }
}"#,
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let host = mount.named_node("host").unwrap();
    let local = mount.named_node("local").unwrap();
    let negated = mount.named_node("negated").unwrap();
    let remote = tree.find_by_key(mount.root(), "remote").unwrap();

    // Resting state before any controller data-* attributes are set.
    assert_eq!(tree.style(local).unwrap().opacity, 1.0);
    assert_eq!(tree.style(negated).unwrap().opacity, 0.2);
    assert_eq!(tree.style(remote).unwrap().opacity, 1.0);

    // Warm up data-active transitions, then assert steady-state zero allocations.
    let ch = tree.intern_state_attr_channel("test-controller");
    tree.set_state_attr(host, ch, "data-active", Some("true"));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(local).unwrap().opacity, 0.4);
    assert_eq!(tree.style(negated).unwrap().opacity, 1.0);
    assert_eq!(tree.style(remote).unwrap().opacity, 0.3);

    tree.set_state_attr(host, ch, "data-active", None);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(local).unwrap().opacity, 1.0);
    assert_eq!(tree.style(negated).unwrap().opacity, 0.2);
    assert_eq!(tree.style(remote).unwrap().opacity, 1.0);

    let alloc = allocation_counter::measure(|| {
        for i in 0..32 {
            let on = i % 2 == 0;
            tree.set_state_attr(host, ch, "data-active", on.then_some("true"));
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(
                tree.style(local).unwrap().opacity,
                if on { 0.4 } else { 1.0 }
            );
            assert_eq!(
                tree.style(negated).unwrap().opacity,
                if on { 1.0 } else { 0.2 }
            );
            assert_eq!(
                tree.style(remote).unwrap().opacity,
                if on { 0.3 } else { 1.0 }
            );
        }
    });
    assert_eq!(alloc.bytes_total, 0);

    // Verify additional state attributes mapped by canonical_pseudo_for_node.
    tree.set_state_attr(host, ch, "data-dragging", Some("true"));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(local).unwrap().opacity, 0.5);
    tree.set_state_attr(host, ch, "data-dragging", None);

    tree.set_state_attr(host, ch, "data-drop-target", Some("true"));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(local).unwrap().opacity, 0.7);
    tree.set_state_attr(host, ch, "data-drop-target", None);

    tree.set_state_attr(host, ch, "data-invalid", Some("true"));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(remote).unwrap().opacity, 0.6);
    tree.set_state_attr(host, ch, "data-invalid", None);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(remote).unwrap().opacity, 1.0);
}

#[test]
fn independent_schema_patches() {
    let bundle = image(
        r#"@fret(1)
tokens Palette as palette { accent: Color = #000000 }
tokens Brand as brand { accent: Color = #ffffff }
export component Main() {
    col @theme(patch: {$palette.accent:#ff0000, $brand.accent:#0000ff}) {
        frame &left(bg:$palette.accent)
        frame &right(bg:$brand.accent)
    }
}"#,
    );
    assert_eq!(bundle.theme_patches().len(), 2);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    for (name, r, b) in [("left", 1., 0.), ("right", 0., 1.)] {
        let color = tree
            .style(mount.named_node(name).unwrap())
            .unwrap()
            .background;
        assert_eq!((color.r, color.b), (r, b));
    }
}

#[test]
fn sibling_and_slot_watches_are_instance_local() {
    let src = r#"@fret(1)
component Surface(){stack {
    frame(key:"fade") {when &viewport.focus_visible {opacity:0.25}}
    slot viewport(handle: &viewport) {frame(key:"fallback")}
}}
export component Main(){col @state_scope(card) {
    frame &before {when &trigger.hover || .checked {opacity:0.25}}
    frame &trigger
    frame &after {when scope::card.hover || .selected {opacity:0.25}}
    frame &other {when .disabled {when &trigger.hover {opacity:0.25}}}
    frame &lift {when &trigger.disabled {when &trigger.hover {opacity:0.25}}}
    Surface() {fill viewport {frame(key:"filled")}}
}}"#;
    let bundle = image(src);
    let (mut t, mut s) = (UiTree::new(), DataStore::new());
    let mut m = bundle
        .mount("Main", &mut t, &mut s, Default::default())
        .unwrap();
    let [before, trigger, after, other, lift] =
        ["before", "trigger", "after", "other", "lift"].map(|n| m.named_node(n).unwrap());
    let card = t.parent(before).unwrap();
    let [fade, filled] = ["fade", "filled"].map(|name| t.find_by_key(m.root(), name).unwrap());
    let mut run = |bits: usize| {
        let [disabled, model, blocked, hover] = [1, 2, 4, 8].map(|bit| bits & bit != 0);
        for node in [trigger, card, filled] {
            t.set_pseudo_state(node, P::DISABLED, blocked);
            t.set_pseudo_state(node, P::HOVERED, hover);
            t.set_pseudo_state(node, P::FOCUS_VISIBLE, hover);
        }
        for node in [before, after, other, lift, fade] {
            t.set_pseudo_state(node, P::DISABLED, disabled);
        }
        t.set_pseudo_state(before, P::CHECKED, model);
        t.set_pseudo_state(after, P::SELECTED, model);
        m.flush(&mut t, &mut s).unwrap();
        for (node, active) in [
            (before, model || hover && !blocked),
            (after, model || hover && !blocked),
            (other, disabled && hover && !blocked),
            (lift, blocked && hover),
            (fade, hover && !blocked),
        ] {
            assert_eq!(
                t.style(node).unwrap().opacity,
                if active { 0.25 } else { 1. },
                "{node:?} {bits}"
            );
        }
    };
    for bits in 0..16 {
        run(bits);
    }
    assert_eq!(
        allocation_counter::measure(|| {
            for bits in 0..16 {
                run(bits);
            }
        })
        .bytes_total,
        0
    );
    m.reload(&bundle, "Main", &mut t, &mut s, Default::default())
        .unwrap();
    assert_eq!(m.named_node("before"), Some(before));
    assert_eq!(m.named_node("trigger"), Some(trigger));
    for n in [card, before, trigger] {
        t.set_pseudo_state(n, P::DISABLED | P::CHECKED | P::HOVERED, false);
    }
    m.flush(&mut t, &mut s).unwrap();
    assert_eq!(t.style(before).unwrap().opacity, 1.);
    t.set_pseudo_state(trigger, P::HOVERED, true);
    m.flush(&mut t, &mut s).unwrap();
    assert_eq!(
        t.style(m.named_node("before").unwrap()).unwrap().opacity,
        0.25
    );
}

#[test]
fn ordered_skin_layers_and_nested_spreads_reload() {
    let src = r#"@fret(1)
skin Base {opacity:0.125; when .disabled {opacity:0.25} when .hover {opacity:0.375}}
skin Accent(strong:Bool=false){match strong {true=>{opacity:0.5},false=>{opacity:0.6}} when .hover {opacity:0.75}}
skin Overlay(active:Bool=true){match active {true=>{when .checked {...Accent(strong:true)}},false=>{...Base}}}
skin Explicit {when .disabled {...Accent}}
skin Parent {opacity:0.1; part label {when .checked {...Accent(strong:true)}}}
component Card(){frame(key:"part") as export part panel: Skin<Paint>}
export component Main(active:Bool=true){col {
    frame &layers(skin:[Base, Base, Base, Base, null, active ? Overlay : Accent])
    frame &inline(skin:[Base,Accent(strong:true)],opacity:0.875){when .hover {opacity:0.9}}
    frame &lift(skin:Explicit)
    row &host(skin:active ? Parent : null){frame &label(hit:.none) as part label}
    Card(){override part panel {when .checked {...Accent(strong:true)}}}
}}"#;
    let (mut t, mut s) = (UiTree::new(), DataStore::new());
    let mut m = image(src)
        .mount("Main", &mut t, &mut s, Default::default())
        .unwrap();
    let [layers, inline, lift] = ["layers", "inline", "lift"].map(|n| m.named_node(n).unwrap());
    let part = t.find_by_key(m.root(), "part").unwrap();
    let label = m.named_node("label").unwrap();
    let host = m.named_node("host").unwrap();
    t.set_pseudo_state(label, P::CHECKED | P::HOVERED, true);
    m.flush(&mut t, &mut s).unwrap();
    assert_eq!(t.style(label).unwrap().opacity, 1.);
    t.set_pseudo_state(label, P::CHECKED | P::HOVERED, false);
    assert_eq!(t.style(label).unwrap().opacity, 1.);
    assert_eq!(t.style(layers).unwrap().opacity, 0.125);
    assert_eq!(t.style(inline).unwrap().opacity, 0.875);
    for node in [layers, inline, part, lift, host] {
        t.set_pseudo_state(node, P::CHECKED, true);
    }
    m.flush(&mut t, &mut s).unwrap();
    for node in [layers, part, label] {
        assert_eq!(t.style(node).unwrap().opacity, 0.5);
    }
    for node in [layers, inline, part, lift, host] {
        t.set_pseudo_state(node, P::HOVERED, true);
    }
    m.flush(&mut t, &mut s).unwrap();
    for node in [layers, part, label] {
        assert_eq!(t.style(node).unwrap().opacity, 0.75);
    }
    assert_eq!(t.style(inline).unwrap().opacity, 0.9);
    let mut toggle = || {
        for hover in [false, true] {
            t.set_pseudo_state(layers, P::HOVERED, hover);
            m.flush(&mut t, &mut s).unwrap();
            assert_eq!(
                t.style(layers).unwrap().opacity,
                if hover { 0.75 } else { 0.5 }
            );
        }
    };
    toggle();
    assert_eq!(allocation_counter::measure(toggle).bytes_total, 0);
    for node in [layers, inline, part, lift, host] {
        t.set_pseudo_state(node, P::DISABLED, true);
    }
    m.flush(&mut t, &mut s).unwrap();
    assert_eq!(t.style(label).unwrap().opacity, 0.5);
    assert_eq!(t.style(lift).unwrap().opacity, 0.75);
    assert_eq!(t.style(layers).unwrap().opacity, 0.25);
    assert_eq!(t.style(part).unwrap().opacity, 0.5);
    let next = image(&src.replace("0.25", "0.375"));
    m.reload(&next, "Main", &mut t, &mut s, Default::default())
        .unwrap();
    let node = m.named_node("layers").unwrap();
    t.set_pseudo_state(node, P::DISABLED, true);
    m.flush(&mut t, &mut s).unwrap();
    assert_eq!(t.style(node).unwrap().opacity, 0.375);
    let other = image(&src.replace("active ? Overlay", "!active ? Overlay"));
    m.reload(&other, "Main", &mut t, &mut s, Default::default())
        .unwrap();
    let node = m.named_node("layers").unwrap();
    t.set_pseudo_state(node, P::DISABLED | P::HOVERED | P::CHECKED, false);
    m.flush(&mut t, &mut s).unwrap();
    assert_eq!(t.style(node).unwrap().opacity, 0.6);
}

#[test]
fn sibling_watch_uses_the_current_loop_iteration() {
    let source = r#"@fret(1)
extern readonly items: List<Int>
export component Main() { col {for i in items key i {
    row(key:f"line{i}") {frame &fade { when &trigger.hover { opacity:0.25 } } frame &trigger}
}}}"#;
    let (mut t, mut s) = (UiTree::new(), DataStore::new());
    let path = s.path("items");
    let list = |values: &[i64]| {
        fret_data::UiValue::from(
            values
                .iter()
                .copied()
                .map(fret_data::UiValue::I64)
                .collect::<Vec<_>>(),
        )
    };
    assert!(s.set(path, list(&[1, 2])));
    let mut mount = image(source)
        .mount(
            "Main",
            &mut t,
            &mut s,
            BundleMountOptions::default().with_extern_paths(&[path]),
        )
        .unwrap();
    let [a, b] = ["line1", "line2"].map(|key| t.find_by_key(mount.root(), key).unwrap());
    let [left, right] = [a, b].map(|row| [t.children(row)[0], t.children(row)[1]]);
    for active in [true, false] {
        t.set_pseudo_state(left[1], P::HOVERED, active);
        t.set_pseudo_state(right[1], P::HOVERED, !active);
        mount.flush(&mut t, &mut s).unwrap();
        assert_eq!(
            t.style(left[0]).unwrap().opacity,
            if active { 0.25 } else { 1. }
        );
        assert_eq!(
            t.style(right[0]).unwrap().opacity,
            if active { 1. } else { 0.25 }
        );
    }
    for keys in [&[3, 2, 1][..], &[2, 3], &[1, 2, 4], &[2, 1]] {
        assert!(s.set(path, list(keys)));
        mount.flush(&mut t, &mut s).unwrap();
        assert_eq!(t.find_by_key(mount.root(), "line2"), Some(b));
        assert_eq!(t.children(b), right);
        if keys == [3, 2, 1] {
            assert_eq!(t.children(a), left);
            let changed = source.replace("col {for", r#"col {text("extra"); for"#);
            assert_ne!(source, changed);
            mount
                .reload(
                    &image(&changed),
                    "Main",
                    &mut t,
                    &mut s,
                    BundleMountOptions::default().with_extern_paths(&[path]),
                )
                .unwrap();
            for (key, row, ids) in [("line1", a, left), ("line2", b, right)] {
                assert_eq!(t.find_by_key(mount.root(), key), Some(row));
                assert_eq!(t.children(row), ids);
            }
        } else if let Some(reinserted) = t.find_by_key(mount.root(), "line1") {
            assert_ne!(reinserted, a);
            assert_ne!(t.children(reinserted)[0], left[0]);
            assert_ne!(t.children(reinserted)[1], left[1]);
        }
        assert_eq!(
            t.find_by_key(mount.root(), "line1").is_some(),
            keys.contains(&1)
        );
        for &active in keys {
            for &key in keys {
                let row = t.find_by_key(mount.root(), &format!("line{key}")).unwrap();
                t.set_pseudo_state(t.children(row)[1], P::HOVERED, key == active);
            }
            mount.flush(&mut t, &mut s).unwrap();
            for &key in keys {
                let row = t.find_by_key(mount.root(), &format!("line{key}")).unwrap();
                assert_eq!(
                    t.style(t.children(row)[0]).unwrap().opacity,
                    if key == active { 0.25 } else { 1. }
                );
            }
        }
    }
}

#[test]
fn nested_forward_watch_resolves_the_enclosing_iteration() {
    let source = r#"@fret(1)
export component Main(){col {for i in [1,2] key i {
    row(key:f"line{i}") {
        for j in [1,2] key j {frame {when &trigger.hover {opacity:0.25}}}
        frame &trigger
    }
}}}"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = image(source)
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let rows = ["line1", "line2"].map(|name| tree.find_by_key(mount.root(), name).unwrap());
    for active in rows {
        for row in rows {
            tree.set_pseudo_state(tree.children(row)[2], P::HOVERED, active == row);
        }
        mount.flush(&mut tree, &mut store).unwrap();
        for row in rows {
            for &reader in &tree.children(row)[..2] {
                assert_eq!(
                    tree.style(reader).unwrap().opacity,
                    if active == row { 0.25 } else { 1. }
                );
            }
        }
    }
}

#[test]
fn sibling_identity_survives_full_reconciliation() {
    for (first, second) in [(true, false), (false, true), (true, true)] {
        let when = |enabled, name| {
            if enabled {
                format!("{{when &{name}.hover {{opacity:0.25}}}}")
            } else {
                String::new()
            }
        };
        let source = format!(
            "@fret(1)\nexport component Main(){{col {{frame &before {}; frame &trigger {}}}}}",
            when(first, "trigger"),
            when(second, "before")
        );
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut m = image(&source)
            .mount("Main", &mut tree, &mut store, Default::default())
            .unwrap();
        let ids = ["before", "trigger"].map(|n| m.named_node(n).unwrap());
        let changed = source.replace("col {", "col {text(\"extra\"); ");
        m.reload(
            &image(&changed),
            "Main",
            &mut tree,
            &mut store,
            Default::default(),
        )
        .unwrap();
        assert_eq!(ids, ["before", "trigger"].map(|n| m.named_node(n).unwrap()));
        for id in ids {
            tree.set_pseudo_state(id, P::HOVERED, true);
        }
        m.flush(&mut tree, &mut store).unwrap();
        for (id, enabled) in ids.into_iter().zip([first, second]) {
            assert_eq!(
                tree.style(id).unwrap().opacity,
                if enabled { 0.25 } else { 1. }
            );
        }
    }
}
#[test]
fn projected_parts_follow_host_through_conditional_spreads() {
    let source = r#"@fret(1)
skin Base(strong:Bool=false) {part label {match strong {true=>{opacity:0.3},false=>{opacity:0.7}}}}
skin Hover {when .hover {...Base(strong:true)}}
skin Disabled {when .disabled {...Base(strong:true)}}
skin Matched(active:Bool=true) {match active {true=>{...Hover},false=>{...Base}}}
component Child(){frame(key:"alias") as export part face: Skin<Paint>}
component Surface(){row(key:"surface",skin:Matched) {slot label(part:label)}}
export component Main(){col {
    row &a(skin:Hover){ Child() as part label = face }
    Surface(){fill label {frame(key:"slot")}}
    row &d(skin:Disabled){frame &label as part label}
}}"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut m = image(source)
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let [alias, slot, surface] =
        ["alias", "slot", "surface"].map(|k| tree.find_by_key(m.root(), k).unwrap());
    for (host, part, pseudo) in [
        (m.named_node("a").unwrap(), alias, P::HOVERED),
        (surface, slot, P::HOVERED),
        (
            m.named_node("d").unwrap(),
            m.named_node("label").unwrap(),
            P::DISABLED,
        ),
    ] {
        assert_eq!(tree.style(part).unwrap().opacity, 1.);
        tree.set_pseudo_state(host, pseudo, true);
        m.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.style(part).unwrap().opacity, 0.3, "{part:?}");
    }
}
#[test]
fn inline_and_skin_spread_order_agree() {
    for (body, expected) in [
        ("...Accent; opacity:0.5", 0.5),
        ("opacity:0.5; ...Accent", 0.2),
    ] {
        let source = format!(
            "@fret(1)\nskin Accent(strong:Bool=true){{ match strong {{true=>{{when .hover {{opacity:0.2}}}},false=>{{opacity:0.4}}}} }} skin Surface {{when .focused {{{body}}}}} export component Main(){{col {{frame &a(skin:Surface); frame &b {{when .focused {{{body}}}}}}}}}"
        );
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut m = image(&source)
            .mount("Main", &mut tree, &mut store, Default::default())
            .unwrap();
        let nodes = ["a", "b"].map(|n| m.named_node(n).unwrap());
        for node in nodes {
            tree.set_pseudo_state(node, P::HOVERED | P::FOCUSED, true);
        }
        m.flush(&mut tree, &mut store).unwrap();
        for node in nodes {
            assert_eq!(
                tree.style(node).unwrap().opacity,
                expected,
                "{body} {node:?}"
            );
        }
    }
}

#[test]
fn unique_component_and_nested_projection_bind_to_the_right_instance() {
    let src = r#"@fret(1)
component Child(){frame}
component Repeater(){col {for i in [1,2] key i {row {slot}}}}
export component Main(){col {
    frame &reader {when &target.hover {opacity:0.25}}
    Child &target()
    Repeater(){frame &inside {when &peer.hover {opacity:0.5}} frame &peer}
}}"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = image(src)
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let reader = mount.named_node("reader").unwrap();
    let target = mount.named_node("target").unwrap();
    let rows = tree.children(tree.parent(reader).unwrap())[2];
    let [a, b] = [0, 1].map(|i| tree.children(rows)[i]);
    tree.set_pseudo_state(target, P::HOVERED, true);
    tree.set_pseudo_state(tree.children(a)[1], P::HOVERED, true);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(reader).unwrap().opacity, 0.25);
    assert_eq!(tree.style(tree.children(a)[0]).unwrap().opacity, 0.5);
    assert_eq!(tree.style(tree.children(b)[0]).unwrap().opacity, 1.);
}
#[test]
fn let_aliases_preserve_disabled_precedence_at_runtime() {
    let source = "@fret(1)\nskin Tone {let off: Bool = .disabled; when !!off {opacity:0.25} when .checked {opacity:0.75}} export component Main(){frame &face(skin:Tone)}";
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = image(source)
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let node = mount.named_node("face").unwrap();
    tree.set_pseudo_state(node, P::DISABLED | P::CHECKED, true);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(node).unwrap().opacity, 0.25);
}

#[test]
fn part_skin_reacts_to_selector_changes_without_touching_the_part() {
    let source = r#"@fret(1)
extern readonly active: Bool
skin Normal {part label {when .hover {opacity:0.25}}}
skin Strong {part label {when .hover {opacity:0.75}}}
export component Main(){row &host(skin:active ? Strong : Normal) {frame &label(hit:.none) as part label}}"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("active");
    assert!(store.set(path, false.into()));
    let mut mount = image(source)
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[path]),
        )
        .unwrap();
    let host = mount.named_node("host").unwrap();
    let label = mount.named_node("label").unwrap();
    tree.set_pseudo_state(host, P::HOVERED, true);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(label).unwrap().opacity, 0.25);
    for active in [true, false] {
        assert!(store.set(path, active.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.style(label).unwrap().opacity,
            if active { 0.75 } else { 0.25 }
        );
    }
}

#[test]
fn caller_part_watches_use_declaring_instance_and_relocated_slots() {
    let src = r#"@fret(1)
component Child(){row {when &peer.focused {opacity:0.75} frame &peer(key:"private");frame(key:"part") as export part body:Skin<Paint>}}
export component Main(){col {Child &child(){override part body {when &peer.hover {opacity:0.5}}} frame &peer {when &child.hover {opacity:0.25}}}}"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut m = image(src)
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let [child, peer] = ["child", "peer"].map(|k| m.named_node(k).unwrap());
    let [private, part] = ["private", "part"].map(|k| tree.find_by_key(m.root(), k).unwrap());
    for on in [false, true, false] {
        tree.set_pseudo_state(private, P::HOVERED | P::FOCUSED, !on);
        tree.set_pseudo_state(peer, P::HOVERED, on);
        tree.set_pseudo_state(child, P::HOVERED, on);
        m.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.style(part).unwrap().opacity, if on { 0.5 } else { 1. });
        assert_eq!(
            tree.style(peer).unwrap().opacity,
            if on { 0.25 } else { 1. }
        );
        assert_eq!(
            tree.style(child).unwrap().opacity,
            if on { 1. } else { 0.75 }
        );
    }
}
#[test]
fn projected_skin_guard_subjects() {
    for condition in [".hover", "&peer.hover"] {
        let source = format!(
            "@fret(1)\nskin Base {{part label {{opacity:0.25}}}} export component Main(){{col {{row &host {{when {condition} {{skin:Base}} frame &label as part label}} frame &peer}}}}"
        );
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut m = image(&source)
            .mount("Main", &mut tree, &mut store, Default::default())
            .unwrap();
        let [host, peer, label] = ["host", "peer", "label"].map(|k| m.named_node(k).unwrap());
        tree.set_pseudo_state(label, P::HOVERED, true);
        let trigger = if condition == ".hover" { host } else { peer };
        for on in [false, true, false] {
            tree.set_pseudo_state(trigger, P::HOVERED, on);
            m.flush(&mut tree, &mut store).unwrap();
            assert_eq!(
                tree.style(label).unwrap().opacity,
                if on { 0.25 } else { 1. },
                "{condition}"
            );
        }
    }
}
#[test]
fn projected_skin_structural_reentry() {
    let src = r#"@fret(1)
extern readonly show:Bool
extern readonly rows:List<Int>
skin Accent {part label {when .hover {opacity:0.25}}}
export component Main(){row &host(skin:Accent){if show {frame(key:"branch") as part label} for i in rows key i {frame(key:f"row{i}") as part label}}}"#;
    let bundle = image(src);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = [store.path("show"), store.path("rows")];
    assert!(store.set(paths[0], false.into()));
    assert!(store.set(paths[1], Vec::<fret_data::UiValue>::new().into()));
    let mut m = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&paths),
        )
        .unwrap();
    for (show, rows) in [(true, 1), (false, 2), (true, 3)] {
        assert!(store.set(paths[0], show.into()));
        assert!(
            store.set(
                paths[1],
                (1..=rows)
                    .map(fret_data::UiValue::I64)
                    .collect::<Vec<_>>()
                    .into()
            )
        );
        m.flush(&mut tree, &mut store).unwrap();
        let mut fresh = UiTree::new();
        let mut other = bundle
            .mount(
                "Main",
                &mut fresh,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&paths),
            )
            .unwrap();
        for on in [true, false] {
            tree.set_pseudo_state(m.named_node("host").unwrap(), P::HOVERED, on);
            fresh.set_pseudo_state(other.named_node("host").unwrap(), P::HOVERED, on);
            m.flush(&mut tree, &mut store).unwrap();
            other.flush(&mut fresh, &mut store).unwrap();
            for key in ["branch".to_string(), format!("row{rows}")] {
                let a = tree
                    .find_by_key(m.root(), &key)
                    .map(|n| tree.style(n).unwrap().opacity);
                let b = fresh
                    .find_by_key(other.root(), &key)
                    .map(|n| fresh.style(n).unwrap().opacity);
                assert_eq!(a, b);
                assert_eq!(
                    a,
                    (show || key != "branch").then_some(if on { 0.25 } else { 1. })
                );
            }
        }
    }
}

#[test]
fn wide_skin_arguments_reuse_scratch_across_hover_and_nested_spreads() {
    for count in [8, 9, 16] {
        let list = |f: fn(usize) -> String| (0..count).map(f).collect::<Vec<_>>().join(",");
        let params = list(|i| format!("p{i}:Number"));
        let forwarded = list(|i| format!("p{i}:p{i}"));
        let args = list(|i| format!("p{i}:0.25"));
        let last = count - 1;
        let src = format!(
            r#"@fret(1)
skin Inner({params}) {{when .hover {{opacity:p{last}}}}}
skin Outer({params}) {{...Inner({forwarded})}}
export component Main(){{frame &face(skin:[Inner({args}), Outer({args})])}}"#
        );
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mounted = image(&src)
            .mount("Main", &mut tree, &mut store, Default::default())
            .unwrap();
        let face = mounted.named_node("face").unwrap();
        let mut toggle = || {
            for on in [true, false] {
                tree.set_pseudo_state(face, P::HOVERED, on);
                mounted.flush(&mut tree, &mut store).unwrap();
                assert_eq!(
                    tree.style(face).unwrap().opacity,
                    if on { 0.25 } else { 1. }
                );
            }
        };
        toggle();
        assert_eq!(
            allocation_counter::measure(|| for _ in 0..16 {
                toggle()
            })
            .bytes_total,
            0,
            "{count} parameters"
        );
    }
}
