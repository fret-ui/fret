//! Freeze B semantic contracts independent of FB-1C ROM emission.
use fret_compiler::{
    MemoryPackageFs, Severity,
    hir::wire_table::CONTROLLERS,
    hir_lint::ProofStatus,
    query::{FileId, PackageId, QueryDb, QueryError},
};
fn project(src: &str) -> (QueryDb, PackageId, FileId) {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "demo/fret.toml",
        "[package]
name='demo'
version='1.0.0'
role='app'
entry='src/main.fret'
",
    );
    fs.insert_text(
        "demo/src/main.fret",
        format!(
            "@fret(1)
{src}
"
        ),
    );
    let mut db = QueryDb::default();
    let p = db
        .load_package_graph(&fs, "demo", None)
        .unwrap_or_else(|e| panic!("{src}: {e:?}"));
    assert!(
        p.load_diagnostics.is_empty(),
        "{src} {:?}",
        p.load_diagnostics
    );
    (db, p.root, p.files_by_path["demo/src/main.fret"])
}
#[track_caller]
fn check(src: &str, code: Option<&str>) {
    let (mut db, p, f) = project(src);
    let mut errors = db
        .module_semantics(f)
        .unwrap_or_else(|e| panic!("{src} {e:?}"))
        .diagnostics
        .clone();
    match db.theme_skin_lut(p) {
        Ok(_) => {}
        Err(QueryError::PackageLoad(d)) => errors.extend(d),
        Err(e) => panic!("{src}: {e:?}"),
    }
    errors.retain(|e| e.severity == Severity::Error);
    assert!(
        code.map_or(errors.is_empty(), |c| errors.iter().any(|e| e.code == c)),
        "{src} expected {code:?}, got {errors:?}"
    );
}
#[test]
fn ownership() {
    check(
        "export component App(inout x: Bool = false) { row }",
        Some("E414"),
    );
    check(
        "export component App(inout x: Bool? = null) { row }",
        Some("E414"),
    );
    check(
        "component Child(inout x: Bool) { if is_provided(x) { row } } export component App(){ Child() }",
        Some("E407"),
    );
    check(
        "component Child(inout value: Bool) { if value { row } } export component App() { state a: Bool = false; Child(value <=> a) }",
        None,
    );
    check(
        "component Child(inout value: Bool) { row } export component App() { Child() }",
        Some("E407"),
    );
    let (mut db, _, file) = project(
        "component Child(inout value: Bool) { state local: Bool = false; toggle(value <=>? value ?? local) } export component App() { Child() }",
    );
    let diagnostics = &db.module_semantics(file).unwrap().diagnostics;
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "E407" && d.message == "value requires a writable binding"),
        "{diagnostics:?}"
    );
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "relay/fret.toml",
        "[package]
name='relay'
version='1.0.0'
role='app'
entry='src/main.fret'
",
    );
    fs.insert_text(
        "relay/src/main.fret",
        "@fret(1)
export component App(inout? x: Bool = true) { row }",
    );
    let output = fret_compiler::compile_package(&fs, "relay", None, &Default::default());
    assert!(
        output.diagnostics.iter().any(|d| d.code == "E414"),
        "{:?}",
        output.diagnostics
    );
    check(
        "export component App(inout? x: Bool?) { if is_provided(x) { let a: Bool = x } }",
        Some("E205"),
    );
    check(
        "export component App(inout? x: Bool, inout y: Bool = state(true)) { if is_provided(x) && x { row } }",
        None,
    );
    check(
        "export component App(inout x: Bool = state(2)) { row }",
        Some("E205"),
    );
    check(
        "state live: Bool = true; export component App(inout x: Bool = state(live)) { row }",
        Some("E413"),
    );
}
#[test]
fn partitions() {
    let src = "export component App(flag: Bool, ...root: Props<Layout, Paint>) { row(...root<Layout>) { if flag { row(...root<Paint>) } else { col(...root<Paint>) } } }";
    check(src, None);
    check(&src.replace("col(...root<Paint>)", "col"), Some("E411"));
    check(
        &src.replace("row(...root<Layout>)", "row(...root<Layout, Paint>)"),
        Some("E411"),
    );
    check(
        "export component App(...root: Props<Control>) { row(...root<Surface>) { col(...root<A11y, Hit>) } }",
        None,
    );
    check(
        "export component App(pad: Length, ...root: Props<Layout - pad>) { row(...root<Layout - pad>) { col(pad_x: pad, pad_top: pad); col(pad_x: pad, pad_y: pad) } }",
        None,
    );
    // Excluding the whole `pad` family from an inner spread while keeping `...root: Props<Layout>`
    // in the signature must fail E411 so sibling keys like `pad_y` cannot be silently dropped.
    check(
        "export component App(pad: Length, ...root: Props<Layout>) { row(...root<Layout - pad>) { col(pad_x: pad) } }",
        Some("E411"),
    );
    // Atomic parameter forwarding (`gap: gap`) satisfies a matching single-key exclusion
    // idempotently across children and cleanly across disjoint if/else branches.
    check(
        "export component App(gap: Length, ...root: Props<Layout>) { row(...root<Layout - gap>) { col(gap: gap); col(gap: gap) } }",
        None,
    );
    check(
        "export component App(flag: Bool, gap: Length, ...root: Props<Layout>) { if flag { row(...root<Layout>) } else { row(...root<Layout - gap>) { col(gap: gap) } } }",
        None,
    );
    check(
        "export component App(gap: Length, ...root: Props<Layout>) { row(...root<Layout - gap>) { col(...root<Layout>); col(gap: gap) } }",
        Some("E411"),
    );
    // A child component's `Layout - pad` exclusions must not pollute an unrelated parent's `...root<Layout>`.
    check(
        "component Inner(...root: Props<Layout - pad>) { col(...root<Layout - pad>) } export component Outer(pad: Length = 8dp, ...root: Props<Layout>) { col(...root<Layout>) { Inner(); row(pad_x: pad) {} } }",
        None,
    );
    check(
        "component Child(...root: Props<Layout - pad>) { col(...root<Layout - pad>) } export component App() { Child(pad_x: 8dp) }",
        Some("E412"),
    );
    check(
        "export component App(...root: Props<Layout>) { row(...root<Layout - pad>) }",
        Some("E411"),
    );
}
#[test]
fn has_slot_validation() {
    check(
        "export component App() { col { if has_slot() { slot }; if has_slot(footer) { slot footer } } }",
        None,
    );
    // A slot name matching a local `let` binding must not create a false provenance dependency.
    check(
        "export component App() { let footer = has_slot(footer); col { if footer { slot footer } } }",
        None,
    );
    check(
        "component Child() { col { slot footer } } export component App() { Child { fill footer => slot footer }; if has_slot(footer) { row } }",
        None,
    );
    check(
        "export component App() { if has_slot(missing) { row } }",
        Some("E205"),
    );
    check(
        "export component App() { if has_slot() { row } }",
        Some("E205"),
    );
    check(
        "skin Bad { when has_slot() { opacity: 0.5 } } export component App() { row(skin: Bad) }",
        Some("E205"),
    );
    check(
        "export component App() { col { if has_slot(\"footer\") { slot footer } } }",
        Some("E205"),
    );
}
#[test]
fn exports() {
    let src = "component Child() { event edit(x: Bool); row {slot;slot label} } component Wrap() {Child(){ export slot; export slot {caption = label}; export on changed = edit }} export component App(){Wrap(){fill caption {row}}}";
    check(src, None);
    check(
        &src.replace("caption = label", "caption = missing"),
        Some("E410"),
    );
    check(
        &src.replace("changed = edit", "{changed = edit, changed = edit}"),
        Some("E408"),
    );
}
#[test]
fn cva() {
    let src = "enum Tone { A, B } skin Chip(tone: Tone = .A, on_flag: Bool = false) {match (tone,on_flag) { (.A,true) => {bg: #fff}, (.B,_) => {bg: #000}, _ => {bg: .transparent} } } export component App(){row}";
    check(src, None);
    check(&src.replace(", _ => {bg: .transparent}", ""), Some("E213"));
    check(&src.replace(".B,_", ".C,_"), Some("E205"));
    let (mut db, p, _) = project(src);
    let lut = db.theme_skin_lut(p).unwrap();
    let t = lut.states.values().next().unwrap();
    for (v, n) in [2, 1, 0, 1].into_iter().enumerate() {
        assert_eq!(t.row_for(v, 0).unwrap(), [(n, false)]);
    }
}
#[test]
fn tiers_and_ladder() {
    let src = "skin Chip {when .high_contrast {bg: #fff} when .disabled && .focus_visible {bg: #ddd} when .hover {bg: #444} else when .pressed {bg: #333} else {bg: #222} when .first_item && .last_item {opacity: 1} } export component App(){row}";
    check(src, None);
    let (mut db, p, _) = project(src);
    let l = db.theme_skin_lut(p).unwrap();
    let t = l.states.values().next().unwrap();
    assert_eq!(t.pseudo_mask, (3 << 22) | 27);
    assert_eq!(t.row_for(0, 3).unwrap(), [(2, false), (0, true)]);
    assert_eq!(t.row_for(0, 2).unwrap(), [(3, false), (0, true)]);
    assert_eq!(
        t.row_for(0, 27).unwrap(),
        [(4, false), (1, false), (0, true)]
    );
}
#[test]
fn budget() {
    let guards = [
        "hover",
        "pressed",
        "checked",
        "invalid",
        "dragging",
        "first_item",
        "last_item",
        "open",
        "selected",
        "focused",
    ];
    let build = |n| {
        format!(
            "skin X {{ when .disabled {{opacity: 0.4}} {} }} export component App(){{row}}",
            guards[..n]
                .iter()
                .map(|k| format!("when .{k} {{ opacity: 1 }}"))
                .collect::<Vec<_>>()
                .join(" ")
        )
    };
    check(&build(8), None);
    check(&build(10), Some("E416"));
}
#[test]
fn scopes() {
    let src = "component Child() {row {when scope::panel.hover {bg: #fff}}} export component App(){stack &host @state_scope(panel) @portal_host(space: .local, clip: .panel, modal: .local) {row {when &host.focused {opacity: 1} Child()}}}";
    check(src, None);
    check(&src.replace("@state_scope(panel)", ""), Some("E310"));
    check(
        &src.replace("row {when &host", "row @portal(to: &host) {when &host"),
        Some("E310"),
    );
    check(
        &src.replace("&host.focused", "&missing.focused"),
        Some("E202"),
    );
    check(&src.replace("panel.hover", "panel.fake"), Some("E205"));
}
#[test]
fn radius_and_group() {
    check(
        "export component App(){row(radius_start: .concentric, radius_bottom: .parent_radius) @item_group}",
        Some("E205"),
    );
    check(
        "export component App(){row(radius:.concentric,radius_start:4px) @item_group}",
        None,
    );
    check(
        "export component App(){row(pad: .concentric)}",
        Some("E205"),
    );
    check(
        r#"export component App(){text("x") @item_group}"#,
        Some("E505"),
    );
}
#[test]
fn wires() {
    let src = "export component App() wraps headless::Toggle {row {row @wire(headless::Toggle::Trigger)}}";
    check(src, None);
    for role in [
        "Toggle::Wrong",
        "Button::Trigger",
        "MenuItem::Trigger",
        "Wrong::Trigger",
        "Toggle::Icon",
    ] {
        check(&src.replace("Toggle::Trigger", role), Some("E205"));
    }
    check(
        &src.replace(
            "row @wire",
            "row @wire(headless::Toggle::Trigger);row @wire",
        ),
        Some("E205"),
    );
    for c in CONTROLLERS {
        let name = c.name;
        check(
            &format!("export component App() wraps headless::{name}::Unknown {{row}}"),
            Some("E205"),
        );
        for r in c.roles {
            check(
                &format!(
                    "export component Part() wraps headless::{name}::{} {{row}}",
                    r.nominal
                ),
                None,
            );
        }
    }
}

#[test]
fn inline_patch() {
    let src = "tokens Ui as ui { text { fg: Color = #fff; dim: Color = #000 } } export component App(){row @theme(patch: {text {fg: .transparent, dim: $ui.text.fg}})}";
    check(src, None);
    check(&src.replace("dim: $ui.text.fg", "fg: #000"), Some("E207"));
    check(
        &src.replace("dim: $ui.text.fg", "other: #000"),
        Some("E413"),
    );
    check(&src.replace(".transparent", "false"), Some("E205"));
    for rhs in [
        "live",
        "$view.width",
        "$env.color_scheme",
        "&h.hover",
        "title",
    ] {
        check(
            &format!(
                "state live: Color = #aaa; {}",
                src.replace("App()", "App(title: Color)")
                    .replace(".transparent", rhs)
            ),
            Some("E413"),
        );
    }
}
#[test]
fn prelude() {
    for (name, key, case) in [
        ("Tabs", "activation", "automatic"),
        ("Tabs", "orientation", "vertical"),
        ("TreeView", "selection_mode", "multiple"),
        ("CommandPalette", "presentation", "embedded"),
    ] {
        let required = match name {
            "Tabs" => "row @wire(headless::Tabs::Tab)",
            "TreeView" => "row @wire(headless::TreeView::Content)",
            "CommandPalette" => {
                "row @wire(headless::CommandPalette::Content) {text_input @wire(headless::CommandPalette::Input)}"
            }
            _ => unreachable!(),
        };
        let src = format!(
            "export component App() wraps headless::{name} {{row({key}: .{case}) {{{required}}}}}"
        );
        check(
            &src.replace(&format!(".{case}"), &format!(r#""{case}""#)),
            Some("E205"),
        );
        check(&src, None);
        check(&src.replace(case, "wrong"), Some("E205"));
    }
}
#[test]
fn host_ink() {
    for (color, status) in [
        (".inherit", ProofStatus::Proved),
        ("#fff", ProofStatus::Failed),
    ] {
        let src = format!(
            r#"component Tip() {{row(bg: #fff, color: #000) {{slot label}}}} export component App() {{Tip() {{fill label {{text("Hint", color: {color})}}}}}}"#
        );
        check(&src, None);
        let (mut db, p, f) = project(&src);
        let app = db.module_scope(f).unwrap().resolve("App").unwrap().owner;
        let lint = db.lint_package(p).unwrap();
        assert!(
            lint.proofs()
                .iter()
                .any(|proof| proof.owner() == app && proof.status() == status),
            "{lint:?}"
        );
    }
}

#[test]
fn mod_isolation() {
    for declaration in [
        "row @wire(headless::Button::Trigger)",
        "row @state_scope(panel)",
        "row @theme(patch: { $Ui.fg: #fff })",
        "row @item_group",
    ] {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "host/fret.toml",
            "[package]
name='host'
version='1.0.0'
role='app'
entry='src/main.fret'",
        );
        fs.insert_text(
            "host/src/main.fret",
            "@fret(1)
export component App(){row as export part surface: Skin<Paint>}",
        );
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
[dependencies]
host={path='../host'}",
        );
        fs.insert_text(
            "patch/src/main.fret",
            format!(
                "@fret(1)
tokens Ui {{fg: Color = #000}}
component Bad() wraps headless::Button {{ {declaration} }}"
            ),
        );
        let out = fret_compiler::compile_package(&fs, "patch", None, &Default::default());
        assert!(
            out.diagnostics
                .iter()
                .any(|d| d.code == "E507" && d.message.contains("wires")),
            "{declaration}: {:?}",
            out.diagnostics
        );
    }
}
#[test]
fn through_fill() {
    let src = "component Leaf() {row {when scope::panel.hover {opacity: 1}}} component Host(){stack &host @portal_host(space: .local, clip: .panel, modal: .local) {row {slot label}}} export component App(){row @state_scope(panel) {Host(){fill label {Leaf()}}}}";
    check(src, None);
    check(
        &src.replace("row {slot", "row @portal(to: &host) {slot"),
        Some("E310"),
    );
    let projected = src.replace("row {slot", "row @state_scope(panel) {slot");
    let renamed = projected.replace("panel) {Host", "other) {Host");
    assert_ne!(projected, renamed);
    check(&renamed, None);
}
#[test]
fn forwarding_preserves_slot_placement_and_role_requirements() {
    for fallback in ["", " {row @wire(headless::ScrollArea::Viewport)}"] {
        let src = format!(
            "component Area() wraps headless::ScrollArea {{ row {{ slot viewport{fallback} }} }}
component Proxy() {{ Area() {{ fill viewport => slot viewport }} }}
component Relay() {{ Proxy() {{ fill viewport => slot body }} }}
export component App() {{ Relay() {{ fill body {{ TARGET }} }} }}"
        );
        let omitted = src.replace("Relay() { fill body { TARGET } }", "Relay()");
        check(&omitted, fallback.is_empty().then_some("E205"));
        for caller in [
            src.clone(),
            src.replace("Relay() { fill body {", "Proxy() { fill viewport {"),
        ] {
            let viewport = "row @wire(headless::ScrollArea::Viewport)";
            check(&caller.replace("TARGET", viewport), None);
            for invalid in [
                "row as part viewport",
                "row {row @wire(headless::ScrollArea::Viewport)}",
                "row @wire(headless::ScrollArea::Viewport); row @wire(headless::ScrollArea::Viewport)",
                "row @wire(headless::Slider::Thumb)",
            ] {
                check(&caller.replace("TARGET", invalid), Some("E205"));
            }
        }
    }
    let separate = "component Area() wraps headless::ScrollArea {row {slot viewport {row @wire(headless::ScrollArea::Viewport)}; slot caption}}
component Proxy() {Area() {fill viewport => slot viewport; fill caption => slot label}}
export component App() {Proxy() {fill viewport {row @wire(headless::ScrollArea::Viewport)}; fill label {text(\"Title\")}}}";
    check(separate, None);
    let open_slots = separate.replace(
        "slot viewport {row @wire(headless::ScrollArea::Viewport)}",
        "slot viewport",
    );
    check(&open_slots, None);
    check(
        &open_slots.replace(
            "row @wire(headless::ScrollArea::Viewport)",
            "row as part viewport",
        ),
        Some("E205"),
    );
    check(&separate.replace("fill viewport {row @wire(headless::ScrollArea::Viewport)}; fill label {text(\"Title\")}", "fill viewport {row}; fill label {row @wire(headless::ScrollArea::Viewport)}"), Some("E205"));
    check(
        &separate.replace(
            "fill viewport {row @wire(headless::ScrollArea::Viewport)",
            "fill viewport {row as part viewport",
        ),
        Some("E205"),
    );
    let alternative = "component Choice(flag: Bool) {if flag {listbox {slot item}} else {tree_view {row @wire(headless::TreeView::Content); slot item}}}
component Proxy(flag: Bool) {Choice(flag: flag) {fill item => slot item}}
export component App() {Proxy(flag: true) {fill item {row @wire(headless::Listbox::Option)}}}";
    check(alternative, None);
    check(
        &alternative.replace("Listbox::Option", "TreeView::Item"),
        None,
    );
    check(
        &alternative.replace("Listbox::Option", "Slider::Thumb"),
        Some("E205"),
    );
    let track = "component Area() wraps headless::ScrollArea {row {row @wire(headless::ScrollArea::Viewport); row @wire(headless::ScrollArea::VerticalTrack) {slot grip}}}
component Proxy() {Area() {fill grip => slot handle}}
export component App() {Proxy() {fill handle {row @wire(headless::ScrollArea::VerticalThumb)}}}";
    check(track, None);
    check(
        &track.replace("VerticalThumb", "HorizontalThumb"),
        Some("E205"),
    );
}

#[test]
fn wire_structure() {
    check(
        "export component App() wraps headless::Toggle {row as export part trigger: Skin<Paint>}",
        Some("E205"),
    );
    for fallback in ["", " {row @wire(headless::ScrollArea::Viewport)}"] {
        let src = format!(
            "component Area() wraps headless::ScrollArea {{row {{slot viewport{fallback}}}}} export component App() {{Area() {{fill viewport {{row @wire(headless::ScrollArea::Viewport)}}}}}}"
        );
        check(&src, None);
        check(
            &src.replace(
                "fill viewport {row @wire(headless::ScrollArea::Viewport)",
                "fill viewport {row as export part viewport: Skin<Paint>",
            ),
            Some("E205"),
        );
    }
    let split = "export component App() wraps headless::SplitPane {row {row @wire(headless::SplitPane::First);row @wire(headless::SplitPane::Handle);row @wire(headless::SplitPane::Second)}}";
    check(split, None);
    check(
        &split.replace(
            "row @wire(headless::SplitPane::Handle)",
            "row {row @wire(headless::SplitPane::Handle)}",
        ),
        Some("E205"),
    );
    let menu = "export component App() wraps headless::Menu {row {col @wire(headless::Menu::Content) {row @wire(headless::Menu::Arrow)}}}";
    check(menu, None);
    check(
        &menu
            .replace("Content) {row", "Content);row")
            .replace("}}}", "}}"),
        Some("E205"),
    );
    let compound = "export component Trigger() wraps headless::Toggle::Trigger {row} component Display(){row as export part trigger: Skin<Paint>} export component App() wraps headless::Toggle {row {Trigger(); Display()}}";
    check(compound, None);
    check(
        &compound.replace("Trigger(); Display()", "Trigger(); Trigger()"),
        Some("E205"),
    );
    let build = |n| {
        format!(
            "export component App() wraps headless::ResizablePanelGroup {{row {{ {} }} }}",
            "row @wire(headless::ResizablePanelGroup::Panel);".repeat(n)
        )
    };
    check(&build(32), None);
    check(&build(33), Some("E205"));
}
#[test]
fn host_branches_and_resets() {
    let src = "component Host(flag: Bool){stack &base @portal_host(space: .local, clip: .panel, modal: .local){if flag {row @portal(to: &base){row {slot label}}} else {row {slot label}}}} export component App(){Host(flag:true){fill label{row}}}";
    check(src, None);
    let (mut db, _, f) = project(src);
    let owner = db.module_scope(f).unwrap().resolve("Host").unwrap().owner;
    let summary = db.component_summary(owner).unwrap();
    let surface = &summary.slot_surface_contracts["label"];
    assert_eq!(surface.lexical_theme, owner);
    let branches = surface.rendered.branches().unwrap();
    assert_eq!(branches.len(), 2);
    assert!(branches[0].host.typography_reset && branches[0].host.backdrop_reset);
    assert!(!branches[1].host.typography_reset);
}

#[test]
fn exclusive_exports_agree_on_public_payload() {
    let src = r#"
component A(){event edit(value: Bool); row {slot label}}
component B(){event change(value: Bool); row {slot title}}
export component App(flag: Bool){
    if flag { A(){export slot {caption = label}; export on changed = edit} }
    else { B(){export slot {caption = title}; export on changed = change} }
}"#;
    check(src, None);
    check(
        &src.replace("change(value: Bool)", "change(value: String)"),
        Some("E408"),
    );
    check(
        &src.replace("caption = title", "caption = title, caption = title"),
        Some("E410"),
    );
}

#[test]
fn match_partitions_are_path_complete() {
    let src = "export component App(flag: Bool, ...root: Props<Surface>) {row {match flag {true => {row(...root<Surface>)} false => {col(...root<Surface>)}}}}";
    check(src, None);
    check(&src.replace("col(...root<Surface>)", "col"), Some("E411"));
    check(
        &src.replace("col(...root<Surface>)", "col(...root<Surface, Paint>)"),
        Some("E411"),
    );
}

#[test]
fn prunes_constant_false_guards_before_charging_axes() {
    let rules = [
        "selected",
        "checked",
        "hover",
        "first_item",
        "last_item",
        "dragging",
        "disabled",
        "pressed",
        "focused",
        "invalid",
        "open",
    ]
    .map(|state| format!("when false && .{state} {{opacity: 0.5}}"))
    .join(" ");
    let src = format!("skin Quiet {{ {rules} }} export component App(){{row}}");
    check(&src, None);
    let (mut db, p, _) = project(&src);
    let lut = db.theme_skin_lut(p).unwrap();
    let table = lut.states.values().next().unwrap();
    assert_eq!(table.entries.len(), 1);
    assert_eq!(table.row_for(0, u32::MAX), Some([].as_slice()));
}

#[test]
fn typed_controller_params_reject_string_literals() {
    let src = "export component App(mode: Activation) wraps headless::Tabs { row(activation: mode) { row @wire(headless::Tabs::Tab) } }";
    check(src, None);
    check(&src.replace("Activation", "Orientation"), Some("E205"));
    check(
        r#"export component App() wraps headless::Tabs {row(activation: "manual") { row @wire(headless::Tabs::Tab) }}"#,
        Some("E205"),
    );
    check(
        "component Private() wraps headless::Tabs::Trigger {row} export component App(){row}",
        Some("E205"),
    );
}

#[test]
fn rendered_ink_inverted_and_unknown() {
    for (paint, status) in [
        ("bg: #000, color: #fff", ProofStatus::Proved),
        ("bg: #000, color: #000", ProofStatus::Failed),
        ("color: #fff", ProofStatus::Unknown),
    ] {
        let src = format!(
            r#"component Host() {{row({paint}) {{slot}}}} export component App() {{Host() {{text("Label", color: .inherit)}}}}"#
        );
        check(&src, None);
        let (mut db, p, f) = project(&src);
        let app = db.module_scope(f).unwrap().resolve("App").unwrap().owner;
        let report = db.lint_package(p).unwrap();
        assert!(
            report
                .proofs()
                .iter()
                .any(|p| p.owner() == app && p.status() == status),
            "{src}: {report:?}"
        );
    }
}

#[test]
fn all_pseudo_receivers_use_rom_bit_order() {
    let names = [
        "hover",
        "pressed",
        "focused",
        "focus_visible",
        "disabled",
        "drop_target",
        "checked",
        "selected",
        "focus_within",
        "invalid",
        "readonly",
        "indeterminate",
        "open",
        "exiting",
        "active",
        "focus_visible_within",
        "starting",
        "ending",
        "empty",
        "placeholder_shown",
        "dragging",
        "resizing",
        "first_item",
        "last_item",
    ];
    for (index, name) in names.iter().enumerate() {
        let src = format!(
            "skin S {{when .{name} {{opacity: 1}}}} export component App(){{row &source @state_scope(panel) {{col {{when &source.{name} && scope::panel.{name} {{opacity: 0.5}}}}}}}}"
        );
        check(&src, None);
        let (mut db, p, _) = project(&src);
        let lut = db.theme_skin_lut(p).unwrap();
        let table = lut.states.values().next().unwrap();
        let bit = 1u32 << index;
        // Only the 9 transient interaction bits (hover, pressed, focused, focus_visible,
        // drop_target, focus_within, focus_visible_within, dragging, resizing) trigger
        // `auto_disabled_gate`; persistent model, validation, disclosure, lifecycle, and
        // structural bits stay active under `.disabled`.
        let auto_gated = matches!(index, 0 | 1 | 2 | 3 | 5 | 8 | 15 | 20 | 21);
        assert_eq!(
            table.pseudo_mask,
            if auto_gated {
                bit | fret_loader::PseudoStateMask::DISABLED
            } else {
                bit
            },
            "{name}"
        );
        assert_eq!(
            table.row_for(0, bit | 16).unwrap().is_empty(),
            auto_gated,
            "{name}"
        );
        assert_eq!(table.row_for(0, bit).unwrap(), [(0, false)], "{name}");
        assert!(table.row_for(0, 0).unwrap().is_empty());
    }
}

#[test]
fn same_tier_preserves_source_order_and_gates_disabled() {
    let src = "skin S {when .reduced_motion {opacity: 0.2} when .disabled && .focus_visible {opacity: 0.5} when .hover && .pressed {opacity: 0.8} when .hover {opacity: 1}} export component App(){row}";
    check(src, None);
    let (mut db, p, _) = project(src);
    let lut = db.theme_skin_lut(p).unwrap();
    let table = lut.states.values().next().unwrap();
    assert_eq!(
        table.row_for(0, 3).unwrap(),
        [(2, false), (3, false), (0, true)]
    );
    assert_eq!(table.row_for(0, 27).unwrap(), [(1, false), (0, true)]);
}

#[test]
fn static_functions_and_shadowed_inputs() {
    check(
        "fn inc(x: Int) -> Int {x + 1} export component App(inout count: Int = state(inc(2))) {row}",
        None,
    );
    let src = "tokens Ui {fg: Color = #fff} const ink: Color = #aaa; export component App(){row @theme(patch: {$Ui.fg: ink})}";
    check(src, None);
    check(&src.replace("App()", "App(ink: Color)"), Some("E413"));
    check(
        &src.replace("$Ui.fg: ink", "$Ui.fg: .inherit()"),
        Some("E413"),
    );
    check(
        "export component App(inout? x: Bool?) {if is_provided(x) && x {row}}",
        Some("E205"),
    );
}

#[test]
fn preference_contrast_checks_both_host_palettes() {
    for (accent, status) in [("#fff", ProofStatus::Proved), ("#000", ProofStatus::Failed)] {
        let src = format!(
            r#"component Pill() {{row(bg: #fff, color: #000) {{when .high_contrast {{bg: #000; color: {accent}}} slot label}}}} export component App() {{Pill() {{fill label {{text("Label", color: .inherit, bg: .transparent)}}}}}}"#
        );
        check(&src, None);
        let (mut db, p, f) = project(&src);
        let app = db.module_scope(f).unwrap().resolve("App").unwrap().owner;
        let report = db.lint_package(p).unwrap();
        assert!(
            report
                .proofs()
                .iter()
                .any(|p| p.owner() == app && p.status() == status),
            "{src}: {report:?}"
        );
    }
}

#[test]
fn explicit_disabled_and_structural_tiers() {
    for expr in [
        "!.disabled",
        ".disabled == false",
        "false == .disabled",
        ".disabled != true",
        "true != .disabled",
    ] {
        let src = format!(
            "skin S {{when {expr} {{opacity:0.1}} when .rtl {{opacity:0.2}} when .first_item {{opacity:0.3}} when .hover && .high_contrast {{opacity:0.4}} when .disabled {{when .focus_visible {{opacity:0.5}}}} }} export component App(){{row}}"
        );
        let (mut db, p, _) = project(&src);
        let lut = db.theme_skin_lut(p).unwrap();
        let table = lut.states.values().next().unwrap();
        assert_eq!(table.tiers, [1, 0, 1, 3, 2, 2], "{expr}");
        assert_eq!(
            table.auto_disabled_gate,
            [false, false, false, true, false, false]
        );
    }
}
#[test]
fn receiver_ownership_and_forwarded_contracts() {
    for src in [
        "struct Inner { label:String } struct Model { inner:Inner } export component App(scope:Model){text(scope.inner.label)}",
        r#"struct Inner { label:String } struct Model { inner:Inner } export component App(){let scope:Model={inner:{label:"x"}};text(scope.inner.label)}"#,
        "export component Content() wraps headless::Menu::Content {col {frame @wire(headless::Menu::Arrow)}} export component App(){row}",
        "export component App(){text_input {export on {change}}}",
        "enum Mode {Slow,Fast} skin S(mode:Mode=Mode::Fast){match mode { Mode::Fast => {opacity:0.5}, _ => {opacity:1} }} export component App(inout mode: Mode = state(Mode::Fast)){row}",
    ] {
        check(src, None);
    }
    let separated_scopes = r#"
struct Inner { hover: Bool }
struct Model { inner: Inner }
export component App(flag: Bool) {
    col @state_scope(panel) {
        if flag {
            let scope: Model = {inner: {hover: true}}
            frame {when scope.inner.hover {opacity: 0.3}}
        }
        frame {when scope::panel.hover {opacity: 0.5}}
    }
}"#;
    check(separated_scopes, None);
    check(
        &separated_scopes.replace(" @state_scope(panel)", ""),
        Some("E310"),
    );
    for (src, code) in [
        (
            "export component App(show:Bool){col {if show {row &peer} frame {when &peer.hover {opacity:0.5}}}}",
            "E310",
        ),
        (
            "export component App() wraps headless::Typo::Trigger {row}",
            "E205",
        ),
        (
            "export component App() wraps fake::Tabs::Trigger {row}",
            "E205",
        ),
        (
            "component Leaf(){slot} export component App(){col @state_scope(card) {Leaf(){fill => slot {frame @portal(to: &host) {frame {when scope::card.hover {opacity:0.5}}}}}}}",
            "E310",
        ),
        (
            "export component C() wraps headless::Menu::Content {row @wire(headless::Menu::Content)} export component App(){row}",
            "E205",
        ),
        (
            "component Child(...root:Props<Layout - pad>){row(...root)} export component App(...root:Props<Layout>){Child(...root<Layout>)}",
            "E412",
        ),
        (
            "struct Form {note:String?} component Child(inout form:Form){text(form.note ?? \"empty\")} export component App(){Child()}",
            "E407",
        ),
        (
            "component Child(inout value:Bool){row} export component App(inout? value:Bool){Child(value <=>? value)}",
            "E407",
        ),
    ] {
        check(src, Some(code));
    }
}
#[test]
fn theme_apply_patch_and_ink_domains() {
    let src = "tokens Palette as ui {fg:Color=#fff} theme Dark for Palette {fg=#000} export component App(){row @theme(apply: Dark,patch: {$ui.fg:false})}";
    check(src, Some("E205"));
    check(&src.replace("false", ".inherit()"), Some("E205"));
    check(&src.replace("fg:false", "missing:#fff"), Some("E413"));
    for prop in [
        "radius_start:.concentric",
        "radius_top_end:.parent_radius",
        "bg:.inherit",
        "outline:.transparent",
        "outline:.inherit",
        "color:.transparent()",
        "radius: true ? .concentric : 2px",
        "color:true ? .inherit : #fff",
    ] {
        check(
            &format!("export component App(){{row({prop})}}"),
            Some("E205"),
        );
    }
}

#[test]
fn negated_preference_guards_stay_out_of_tier_three() {
    let src = r#"
skin RaisedGuardMatrix {
    when !.disabled && !.focus_visible && !.high_contrast && !.pressed {
        bg: #111111
    }
    when !.reduced_motion && !.high_contrast {
        opacity: 0.9
    }
    when !(.high_contrast || .reduced_motion) {
        opacity: 0.95
    }
    when .high_contrast == false {
        opacity: 0.98
    }
    when .selected && !.disabled {
        bg: #222222
    }
    when .disabled && !.high_contrast {
        bg: #333333
    }
    when .high_contrast {
        bg: #444444
    }
    when .high_contrast && !.reduced_motion {
        bg: #555555
    }
    when .reduced_motion {
        opacity: 1.0
    }
    when $env.prefers_high_contrast {
        bg: #666666
    }
    when !$env.prefers_high_contrast {
        bg: #777777
    }
}
export component App() {
    row(skin: RaisedGuardMatrix)
}
"#;
    let (mut db, p, f) = project(src);
    let sema = db.module_semantics(f).unwrap();
    let errors: Vec<_> = sema
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    let lut = db.theme_skin_lut(p).expect("skin lut");
    let table = lut
        .states
        .values()
        .next()
        .expect("RaisedGuardMatrix state table");
    assert_eq!(table.tiers, vec![1, 0, 0, 0, 1, 2, 3, 3, 3, 3, 0]);
}

#[test]
fn wire_key_type_preserves_item_key_over_presentation_key() {
    let src = r#"
struct RowItem { id: RowKey; label: String }
struct Move { from: RowKey; to: RowKey }
extern items: List<RowItem>?
extern source_key: RowKey
action picked(RowKey)
action moved(Move)

export component OptionRow(item_key: RowKey, label: String, key: String = "") wraps headless::CommandPalette::Option {
    row(item_key: item_key, key: key) { text(label) }
}

export component PaletteAndTransfer() {
    col() {
        command_palette() {
            on select(key: next) => {
                if let k = next { emit picked(k) }
            }
            col() @wire(headless::CommandPalette::Content) {
                text_input(a11y_label: "Search") @wire(headless::CommandPalette::Input)
                if let list = items {
                    for item, idx in list key item.id {
                        OptionRow(item_key: item.id, label: item.label, key: f"row-{idx}")
                    }
                }
            }
        }
        slot_transfer() {
            on transfer(from: src, to: dst) => emit moved({ from: src, to: dst })
            row() {
                frame(key: "source", item_key: source_key) @wire(headless::SlotTransfer::Slot)
                frame(key: "target", item_key: 2u64) @wire(headless::SlotTransfer::Slot)
            }
        }
    }
}
"#;
    let (mut db, p, f) = project(src);
    let sema = db.module_semantics(f).unwrap();
    let errors: Vec<_> = sema
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    let encoded = db.emit_package_rom(p).expect("encode ABI v1 bundle");
    assert!(!encoded.is_empty());
}

#[test]
fn branched_single_root_whole_spread_and_conditional_transparent_compile() {
    let valid = r#"
component PressFace(label: String, ...root: Props<Layout, Paint, Typography, A11y>) {
    row(...root) { text(label) }
}
component HoldFace(label: String, ...root: Props<Layout, Paint, Typography, A11y>) {
    stack(...root) { text(label) }
}
export component PolyButton(
    label: String,
    hold: Bool = false,
    ...root: Props<Layout, Paint, Typography, A11y>,
) {
    if !hold {
        PressFace(label: label, ...root)
    } else {
        HoldFace(label: label, ...root)
    }
}
export component App(hold: Bool = false, muted: Bool = false) {
    col(bg: muted ? .transparent : #ffffff, border_color: muted ? .transparent : #111111) {
        PolyButton(key: "poly", label: "Run", hold: hold, pad_x: 8dp)
    }
}
"#;
    let (mut db, p, f) = project(valid);
    let sema = db.module_semantics(f).unwrap();
    let errors: Vec<_> = sema
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    let encoded = db.emit_package_rom(p).expect("encode ABI v1 bundle");
    assert!(!encoded.is_empty());

    // Missing `...root` on one mutually-exclusive branch must still fail E411.
    check(
        r#"
component A(...root: Props<Layout, Paint>) { row(...root) }
component B() { row }
export component Bad(flag: Bool = false, ...root: Props<Layout, Paint>) {
    if flag { A(...root) } else { B() }
}
export component App() { Bad() }
"#,
        Some("E411"),
    );

    // Child root grant narrower than caller whole spread on a branch must still fail E412.
    check(
        r#"
component A(...root: Props<Layout, Paint>) { row(...root) }
component Narrow(...root: Props<Layout>) { row(...root) }
export component Bad(flag: Bool = false, ...root: Props<Layout, Paint>) {
    if flag { A(...root) } else { Narrow(...root) }
}
export component App() { Bad() }
"#,
        Some("E412"),
    );

    // `wraps` still requires a single concrete root node (never a branched `if`/`else`).
    check(
        r#"
export component BadWrap(flag: Bool = false) wraps headless::Button {
    if flag { row } else { col }
}
export component App() { BadWrap() }
"#,
        Some("E411"),
    );
}

#[test]
fn auto_disabled_gate_preserves_model_states_and_gates_transient_interactions() {
    let src = r#"
skin ChoiceMark {
    opacity: 0.0
    bg: #ffffff
    when .checked {
        opacity: 1.0
        bg: #111111
    }
    when .hover {
        bg: #222222
    }
    when .checked && .hover {
        bg: #333333
    }
    when .disabled {
        bg: #888888
    }
}
export component App() {
    row(skin: ChoiceMark)
}
"#;
    let (mut db, p, f) = project(src);
    let sema = db.module_semantics(f).unwrap();
    let errors: Vec<_> = sema
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    let lut = db.theme_skin_lut(p).unwrap();
    let skin_owner = db
        .module_scope(f)
        .unwrap()
        .resolve("ChoiceMark")
        .unwrap()
        .owner;
    let table = lut.states.get(&skin_owner).expect("ChoiceMark LUT");
    // Guard order: 0=.checked, 1=.hover, 2=.checked && .hover, 3=.disabled
    assert_eq!(table.auto_disabled_gate, vec![false, true, true, false]);
    assert_eq!(table.tiers, vec![1, 1, 1, 2]);
}

#[test]
fn guarded_spreads_are_acyclic_and_respect_part_grants() {
    let source = "skin Base {part panel {when .checked {...Variant}}} skin Variant(flag:Bool=false){match flag {true=>{...Base},false=>{opacity:1}}} export component App(){row(skin:Base)}";
    let (mut db, p, _) = project(source);
    let Err(QueryError::PackageLoad(errors)) = db.theme_skin_lut(p) else {
        panic!("cycle accepted")
    };
    assert!(
        errors.iter().any(|d| d.code == "E416"
            && (d.message.contains("Base -> Variant -> Base")
                || d.message.contains("Variant -> Base -> Variant"))),
        "{errors:?}"
    );
    let src = "skin Decoration {w:12dp} component Panel(){row as export part surface: Skin<Paint>} export component App(){Panel(){override part surface {when .hover {...Decoration}}}}";
    check(src, Some("E412"));
    check(&src.replace("w:12dp", "opacity:0.5"), None);
}
#[test]
fn handle_structural_boundaries_and_scope_migration() {
    check(
        "component Private(){frame &inner} export component App(){col {Private(); frame {when &inner.hover {opacity:0.5}}}}",
        Some("E310"),
    );
    for body in [
        "row &peer; frame {when &peer.hover {opacity:0.5}}",
        "frame {when &peer.hover {opacity:0.5}} row &peer",
        "if true {row &peer; if true {frame {when &peer.hover {opacity:0.5}}}}",
        "for n in [1,2] key n {row &peer; frame {when &peer.focus_visible {opacity:0.5}}}",
    ] {
        check(&format!("export component App(){{col {{{body}}}}}"), None);
    }
    for body in [
        "if show {row &peer} else {frame {when &peer.hover {opacity:0.5}}}",
        "for n in [1,2] key n {row &peer} frame {when &peer.hover {opacity:0.5}}",
        "match show {true=>{row &peer},false=>{frame {when &peer.hover {opacity:0.5}}}}",
        "row &peer; frame @portal(to:&host){when &peer.hover {opacity:0.5}}",
        "frame {when scope.card.hover {opacity:0.5}}",
    ] {
        check(
            &format!(
                "export component App(show:Bool){{col &host @portal_host(space:.local,clip:.panel,modal:.local) @state_scope(card) {{{body}}}}}"
            ),
            Some("E310"),
        );
    }
}

#[test]
fn state_handles_require_single_roots_and_local_projections() {
    for content in ["", "row; frame", "for item in rows key item { frame }"] {
        check(
            &format!(
                "component Child(rows: List<Int> = []) {{{content}}} export component App(){{col {{Child &peer();frame {{when &peer.hover {{opacity:0.5}}}}}}}}"
            ),
            Some("E310"),
        );
    }
    let prefix = "component Repeater(){col {for item in [1,2] key item {slot}}}";
    check(
        &format!(
            "{prefix} export component App(){{col {{Repeater() {{frame &peer}} frame {{when &peer.hover {{opacity:0.5}}}}}}}}"
        ),
        Some("E310"),
    );
    check(
        &format!(
            "{prefix} export component App(){{Repeater() {{frame &peer; frame {{when &peer.hover {{opacity:0.5}}}}}}}}"
        ),
        None,
    );
}
#[test]
fn skin_list_leaves_are_declarations() {
    let src = "skin Base {opacity:1} export component App(id:u64, on_flag:Bool){row(skin:[Base,on_flag ? Base : id])}";
    check(src, Some("E416"));
    check(&src.replace("on_flag ? Base : id", "id"), Some("E416"));
    check(&src.replace("Base : id", "Base : null"), None);
}
#[test]
fn disabled_alias_polarity() {
    let (mut db, p, _) = project(
        "skin Style {let off: Bool = .disabled; when off {opacity:0.25} when !off {opacity:0.5} when !!off {opacity:0.75}} export component App(){frame(skin:Style)}",
    );
    let lut = db.theme_skin_lut(p).unwrap();
    assert_eq!(lut.states.values().next().unwrap().tiers, [2, 1, 2]);
    let (mut db, p, _) = project(
        "skin Style {let off: Bool = .disabled; part label {let off: Bool = !off; when off {opacity:0.5}} when off {opacity:0.25}} export component App(){row(skin:Style){frame as part label}}",
    );
    let lut = db.theme_skin_lut(p).unwrap();
    assert_eq!(lut.states.values().next().unwrap().tiers, [1, 2]);
}

#[test]
fn exported_skin_caps_follow_spreads() {
    let caps = |body: &str| {
        let (mut db, p, _) = project(&format!(
            "skin Base {{opacity:0.5; part label {{font_size:14dp}}}} skin Middle {{...Base}} export skin Surface {{{body}}} export component App(){{row}}"
        ));
        let lib = db.compiled_library(p).unwrap();
        let Some(fret_compiler::query::PublicExportSymbol::Skin {
            root_caps,
            part_caps,
            ..
        }) = lib.lookup_symbol(".", "Surface")
        else {
            panic!("{:?}", lib.exports)
        };
        assert_ne!(*root_caps, 0);
        assert_ne!(part_caps["label"], 0);
        (*root_caps, part_caps.clone())
    };
    assert_eq!(
        caps("opacity:0.5;part label {font_size:14dp}"),
        caps("when .hover {...Middle}")
    );
}

#[test]
fn spread_first_node_matches() {
    for arms in [
        "true=>{...Base},false=>{opacity:0.5}",
        "true=>{opacity:0.5},false=>{...Base}",
        "true=>{...Base},false=>{...Base}",
        "true=>{match flag {_=>{...Base}}},false=>{...Base}",
    ] {
        let src = format!(
            "@fret(1)\n skin Base {{opacity:0.2}} export component App(flag:Bool) {{row {{ match flag {{{arms}}} }} }}"
        );
        let formatted = fret_compiler::format_source(&src).unwrap();
        assert_eq!(fret_compiler::format_source(&formatted).unwrap(), formatted);
        assert_eq!(
            src.matches("...Base").count(),
            formatted.matches("...Base").count()
        );
    }
}

#[test]
fn static_skin_values_and_spread_inputs() {
    for body in [
        "let pick = Base; row",
        "let picks = [Base]; row",
        "row(key:Base)",
        "let pick = Base();row",
    ] {
        check(
            &format!("skin Base {{opacity:0.2}} export component App(){{{body}}}"),
            Some("E416"),
        );
    }
    check(
        "skin Base {opacity:0.2} component Child(skin:u64){row(key:skin)} export component App(){Child(skin:Base)}",
        Some("E416"),
    );
    for prop in ["pick", "[pick]", "[Base,active ? pick : Base]"] {
        check(
            &format!(
                "skin Base {{opacity:0.2}} export component App(active:Bool){{let pick = Base; row(skin:{prop})}}"
            ),
            Some("E416"),
        );
    }
    let base = "skin Base(active:Bool=false){when active {opacity:0.5}}";
    for arg in ["enabled", "alias", ".hover"] {
        check(
            &format!(
                "{base} export component App(enabled:Bool){{let alias=enabled;row {{when .hover {{...Base(active:{arg})}}}}}}"
            ),
            Some("E416"),
        );
    }
    check(
        &format!(
            "{base} skin Outer(on_flag:Bool=true){{...Base(active:on_flag)}} export component App(enabled:Bool){{row(skin:[Outer, enabled ? Base(active:true) : null]) {{when .hover {{...Base(active:false)}}}}}}"
        ),
        None,
    );
}

#[test]
fn projection_and_physical_root_counts() {
    let maybe = "component Maybe(show:Bool){row {if show {slot}}} component Wrap(show:Bool){Maybe(show:show){export slot}}";
    for tag in ["Maybe", "Wrap"] {
        for cond in ["true", "false", "show"] {
            check(
                &format!(
                    "{maybe} export component App(show:Bool){{col {{{tag}(show:{cond}){{frame &peer}} frame {{when &peer.hover {{opacity:0.3}}}}}}}}"
                ),
                Some("E310"),
            );
        }
    }
    for (body, code) in [
        ("row(display:.contents){frame;frame}", None),
        (
            "stack &host @portal_host(space:.local,clip:.panel,modal:.local); frame @portal(to:&host)",
            Some("E310"),
        ),
        ("if show {frame} else {row}", None),
    ] {
        check(
            &format!(
                "component Child(show:Bool=true){{{body}}} export component App(){{col {{Child &peer();frame {{when &peer.hover {{opacity:0.3}}}}}}}}"
            ),
            code,
        );
    }
}
#[test]
fn slot_capabilities_include_transitive_spreads() {
    for skin in ["Base", "Outer", "Conditional", "Deep"] {
        check(
            &format!(
                "skin Base {{part label {{opacity:0.5}}}} skin Outer {{...Base}} skin Conditional {{when .hover {{...Base}}}} skin Deep {{...Conditional}} component Child(...root:Props<Layout>){{row(...root)}} component Host(){{row(skin:{skin}){{slot label(part:label)}}}} export component App(){{Host(){{fill label {{Child()}}}}}}"
            ),
            Some("E412"),
        );
    }
}
#[test]
fn indexed_sibling_ring() {
    for count in [32, 256, 1024] {
        let rows = (0..count)
            .map(|i| {
                format!(
                    "frame &n{i} {{when &n{}.hover {{opacity:0.5}}}}",
                    (i + 1) % count
                )
            })
            .collect::<Vec<_>>()
            .join(";");
        check(&format!("export component App(){{col {{{rows}}}}}"), None);
    }
}

#[test]
fn boolean_alias_tiers_match_literals() {
    for (state, expected) in [("disabled", [1, 1, 2, 1]), ("high_contrast", [0, 0, 3, 0])] {
        let (mut db, p, _) = project(&format!(
            "skin Tone {{let f:Bool=false;let g:Bool=!( !f ); when .{state} == false {{opacity:0.1}} when .{state} == g {{opacity:0.2}} part label {{let f:Bool=!f;when .{state} == f {{opacity:0.3}} when .{state} == g {{opacity:0.4}}}}}} export component App(){{row(skin:Tone){{frame as part label}}}}"
        ));
        assert_eq!(
            db.theme_skin_lut(p)
                .unwrap()
                .states
                .values()
                .next()
                .unwrap()
                .tiers,
            expected
        );
    }
}

#[test]
fn retained_roots_follow_fills_fallbacks_and_recursive_uncertainty() {
    let prefix = "component Host(){slot {frame}} component Relay(){Host(){export slot}}";
    for (call, code) in [
        ("Relay &peer()", None),
        ("Relay &peer(){row(display:.contents){frame;frame}}", None),
        ("Relay &peer(){frame;row}", Some("E310")),
        ("Relay &peer(){if show {row}}", Some("E310")),
    ] {
        check(
            &format!(
                "{prefix} export component App(show:Bool){{col {{{call};frame {{when &peer.hover {{opacity:0.3}}}}}}}}"
            ),
            code,
        );
    }
    check(
        "component Recursive() @max_depth(3, remaining as rem){if rem > 0 {Recursive()} else {row}} export component App(){col {Recursive &peer();frame {when &peer.hover {opacity:0.3}}}}",
        Some("E310"),
    );
}

#[test]
fn guarded_and_fallback_fills_do_not_publish_conditional_handles() {
    for (body, fill) in [
        ("row {slot face}", "fill face when show"),
        ("row {slot outer {slot face}}", "fill face"),
    ] {
        check(
            &format!(
                "component Host(){{{body}}} export component App(show:Bool){{col {{Host(){{{fill} {{frame &peer}}}} frame {{when &peer.hover {{opacity:0.3}}}}}}}}"
            ),
            Some("E310"),
        );
    }
}
