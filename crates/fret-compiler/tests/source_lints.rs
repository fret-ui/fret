use fret_compiler::{CompileOptions, CompileOutput, MemoryPackageFs, Severity, compile_package};

fn check(source: &str, lints: &str) -> CompileOutput {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "ui/fret.toml",
        format!(
            r#"
[package]
name = 'ui'
version = '1.0.0'
role = 'app'
entry = 'src/main.fret'
[i18n]
canonical = 'locales/en-US.ftl'
locales = ['en-US', 'az-Arab']
[lints]
{lints}
"#
        ),
    );
    fs.insert_text("ui/locales/en-US.ftl", "");
    fs.insert_text("ui/locales/az-Arab.ftl", "");
    let source = format!("@fret(1)\n{source}");
    let parsed = fret_syntax::parse(&source);
    assert!(parsed.is_ok(), "{:#?}", parsed.diagnostics());
    fs.insert_text("ui/src/main.fret", &source);
    compile_package(&fs, "ui", None, &CompileOptions::default())
}

fn lint(output: &CompileOutput, rule: &str) -> Option<Severity> {
    output
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == rule)
        .map(|diagnostic| {
            assert_eq!(diagnostic.path, "ui/src/main.fret");
            assert!(diagnostic.span.is_some());
            diagnostic.severity
        })
}

const THEME: &str = r#"
tokens Palette as palette { space: Length = 8dp; paint: Color = #fff }
theme large for Palette { space = 16dp }
export component App(large_type: Bool) {
    col(w: 1fr, h: 1fr) @theme(apply: large_type ? large : Palette) {
        for item in [1, 2] key item { row(w: $palette.space) }
    }
}
"#;

const GRADIENT: &str = r#"
export component App(active: Bool) {
    col {
        for item in [1, 2] key item {
            row(bg: linear_gradient(0deg, [(active ? #fff : #000, 0%), (#fff, 100%)]))
        }
    }
}
"#;

const MOTION: &str = r#"
keyframes fade { to { opacity: 0.0 } }
export component App() {
    row @animation(frames: fade, duration: 0.4s, delay: 101ms, phase: .exit, track: "fade")
}
"#;

#[test]
fn every_layout_perf_and_a11y_lint_uses_manifest_levels() {
    for (group, code, source) in [
        (
            "layout",
            "empty_stretch_in_fit",
            "export component App() { col(w: .fit) { row(w: 1fr) } }\n",
        ),
        (
            "layout",
            "truncate_with_inline_margin",
            "export component App() { col { text(\"label\", truncate: true, margin_start: 4dp) } }\n",
        ),
        (
            "layout",
            "unbounded_scroll_viewport",
            "export component App() { col(h: .fit) { scroll_view { row } } }\n",
        ),
        (
            "layout",
            "shrinkable_scroll_child",
            "export component App() { scroll_view(axis: .y, h: 80dp) { col { text(\"Row\") } } }\n",
        ),
        (
            "layout",
            "aspect_ratio_overconstrained",
            "export component App() { row(size: 100dp, aspect_ratio: 2.0) }\n",
        ),
        (
            "layout",
            "split_scope_unbounded_lead",
            "export component App() { col(w: 1fr, split_scope: { ratio: 0.5, min: 48dp }) }\n",
        ),
        (
            "layout",
            "physical_edge_in_rtl_project",
            "export component App() { row(pad_left: 8dp) }\n",
        ),
        ("perf", "theme_geom_invalidation_hotspot", THEME),
        ("perf", "exit_snapshot_long_duration", MOTION),
        ("perf", "hot_list_dynamic_gradient", GRADIENT),
        (
            "a11y",
            "redundant_accessible_role",
            "export component App() { row(role: .button) { row(role: .button) } }\n",
        ),
        (
            "a11y",
            "nested_interactive_control",
            "export component App() { button { col { row(role: .link) } } }\n",
        ),
        (
            "a11y",
            "small_coarse_touch_target",
            "export component App() { row(role: .button, size: 32dp) }\n",
        ),
        (
            "layout",
            "misplaced_controller_config",
            "export component Charge() wraps headless::HoldButton { out hold_duration: Duration = 700ms\n row }\n",
        ),
        (
            "layout",
            "incompatible_controller_topology",
            "export component Split() wraps headless::SplitPane { flow { box; box } }\n",
        ),
        (
            "a11y",
            "invalid_a11y_relation_ref",
            "export component App() { row(labelled_by: \"#field_label\") }\n",
        ),
        (
            "a11y",
            "overlay_dismiss_deadlock",
            "export component App(open: Bool) { stack &host @portal_host(space: .surface, clip: .surface, modal: .surface) { box(open: open) @portal(to: &host) { text(\"Locked\") } } }\n",
        ),
    ] {
        let warn = check(source, &format!("{code} = 'warn'"));
        assert_eq!(
            lint(&warn, code),
            Some(Severity::Warning),
            "{code}: {:#?}",
            warn.diagnostics
        );
        assert_eq!(
            lint(&check(source, &format!("{code} = 'allow'")), code),
            None,
            "{code}"
        );
        assert_eq!(
            lint(&check(source, &format!("{code} = 'deny'")), code),
            Some(Severity::Error),
            "{code}"
        );
        let forbid = check(source, &format!("{group} = 'forbid'\n{code} = 'allow'"));
        assert_eq!(
            lint(&forbid, code),
            Some(Severity::Error),
            "{code}: {:#?}",
            forbid.diagnostics
        );
    }
}

#[test]
fn scroll_child_lint_checks_the_scroll_axes_through_layout_and_component_boundaries() {
    let rule = "shrinkable_scroll_child";
    for (axis, sizing, expected) in [
        (".y", "w: 80dp", Some(Severity::Warning)),
        (".x", "h: 80dp", Some(Severity::Warning)),
        (".both", "w: .fit, h: 1fr", Some(Severity::Warning)),
        (".both", "w: .fit, h: clamp(0dp, .fit, 240dp)", None),
        (".y", "h: 120dp", None),
        (".x", "w: 120dp", None),
        (".y", "skin: ContentSizing", None),
    ] {
        let source = format!(
            r#"
skin ContentSizing {{ h: .fit }}
component Content() {{ col({sizing}) {{ text("Content") }} }}
component Viewport() {{ scroll_view(axis: {axis}, w: 80dp, h: 80dp) {{ slot }} }}
export component App(show: Bool) {{
    Viewport() {{
        if show {{ row(display: .contents) {{ Content() }} }}
        text("Intrinsic leaf")
    }}
}}
"#
        );
        let output = check(&source, "");
        assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
        assert_eq!(
            lint(&output, rule),
            expected,
            "{axis}, {sizing}: {:#?}",
            output.diagnostics
        );
    }
}

#[test]
fn nested_interactive_lint_follows_owners_across_branches_and_components() {
    let rule = "nested_interactive_control";
    let definitions = r#"
component Action() wraps headless::Button { row { slot } }
component Inner() { row { col(role: .link) } }
component RoleAction() { row(role: .button) { slot } }
"#;
    for (nodes, count) in [
        ("Action() { frame { if show { Inner() } } }", 1),
        ("button { frame { if show { Action() } } }", 1),
        ("row(role: .link) { col { button } }", 1),
        ("RoleAction() { frame { row(role: .textarea) } }", 1),
        ("button { col { row(role: .menu_item_checkbox) } }", 1),
        ("col { button; row { Action() }; Inner() }", 0),
        ("button { row(a11y: .decorative) { text(\"Icon\") } }", 0),
    ] {
        let source = format!("{definitions}\nexport component App(show: Bool) {{ {nodes} }}\n");
        let output = check(&source, "");
        assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
        assert_eq!(
            output
                .diagnostics
                .iter()
                .filter(|item| item.code == rule)
                .count(),
            count,
            "{nodes}: {:#?}",
            output.diagnostics
        );
    }

    let wrapped = check(
        "export component App() wraps headless::Button { row { frame { button } } }",
        "",
    );
    assert_eq!(lint(&wrapped, rule), Some(Severity::Warning));
}

#[test]
fn layout_lints_allow_sibling_support_bounds_and_ltr_islands() {
    for (rule, source) in [
        (
            "empty_stretch_in_fit",
            "export component App() { col(w: .fit) { row(w: 120dp); row(w: 1fr) } }\n",
        ),
        (
            "empty_stretch_in_fit",
            "export component App() { col(w: .fit) { row(w: clamp(16dp, 1fr, .unbounded)) } }\n",
        ),
        (
            "truncate_with_inline_margin",
            "export component App() { row { text(\"label\", truncate: true, margin_x: 8dp) } }\n",
        ),
        (
            "truncate_with_inline_margin",
            "export component App() { col { text(\"label\", truncate: true, margin_start: 0dp) } }\n",
        ),
        (
            "unbounded_scroll_viewport",
            "export component App() { col(h: .fit) { scroll_view(h: clamp(0dp, .fit, 200dp)) { row } } }\n",
        ),
        (
            "aspect_ratio_overconstrained",
            "export component App() { row(w: 100dp, aspect_ratio: 2.0) }\n",
        ),
        (
            "split_scope_unbounded_lead",
            "export component App() { col(w: 1fr, split_scope: { ratio: 0.5, min: 48dp, max: 128dp }) }\n",
        ),
        (
            "physical_edge_in_rtl_project",
            "export component App() { row { row(pad_start: 8dp); row(direction: .ltr, pad_left: 8dp) } }\n",
        ),
    ] {
        assert_eq!(
            lint(&check(source, "layout = 'warn'"), rule),
            None,
            "{rule}"
        );
    }
}

#[test]
fn static_gradient_stops_paint_only_themes_and_exact_exit_limit_are_quiet() {
    let paint = THEME.replace("w: $palette.space", "bg: $palette.paint");
    assert_eq!(
        lint(&check(&paint, ""), "theme_geom_invalidation_hotspot"),
        None
    );
    let constant = GRADIENT.replace("active ? #fff : #000", "#000");
    assert_eq!(
        lint(&check(&constant, ""), "hot_list_dynamic_gradient"),
        None
    );
    let boundary = MOTION.replace("101ms", "100ms");
    assert_eq!(
        lint(&check(&boundary, ""), "exit_snapshot_long_duration"),
        None
    );
}

#[test]
fn a11y_lints_respect_roles_hit_testing_and_the_44_dp_boundary() {
    let source = r#"
export component App() {
    row(role: .button, size: 44dp) {
        row(role: .checkbox, size: 44dp)
        row(size: 24dp, hit: .none) { on press => emit clicked() }
    }
}
action clicked()
"#;
    let output = check(source, "a11y = 'warn'");
    assert_eq!(lint(&output, "redundant_accessible_role"), None);
    assert_eq!(lint(&output, "small_coarse_touch_target"), None);
}

#[test]
fn new_authoring_lints_catch_real_traps_and_stay_quiet_on_valid_patterns() {
    // 1. misplaced_controller_config catches stale alias & config out ports, allows root config.
    let bad_alias = check(
        "export component Charge() wraps headless::HoldButton { out cancel_distance: Length = 9px\n row }\n",
        "",
    );
    assert_eq!(
        lint(&bad_alias, "misplaced_controller_config"),
        Some(Severity::Warning)
    );
    let good_charge = check(
        "export component Charge() wraps headless::HoldButton { row(hold_duration: 700ms, cancel_threshold: 9px) }\n",
        "",
    );
    assert_eq!(lint(&good_charge, "misplaced_controller_config"), None);

    // 2. incompatible_controller_topology catches wrapping flow, allows flow(wrap: false) and row.
    let good_split_flow = check(
        "export component Split() wraps headless::SplitPane { flow(wrap: false) { box; box } }\n",
        "",
    );
    assert_eq!(
        lint(&good_split_flow, "incompatible_controller_topology"),
        None
    );

    // 3. invalid_a11y_relation_ref catches string branch, stays quiet on scoped &handle even when condition compares a string.
    let bad_ternary = check(
        "export component App(label: String) { col { text &lbl(label); row(labelled_by: label == \"\" ? null : \"#lbl\") } }\n",
        "",
    );
    assert_eq!(
        lint(&bad_ternary, "invalid_a11y_relation_ref"),
        Some(Severity::Warning)
    );
    let good_handle = check(
        "export component App(label: String) { col { text &lbl(label); row(labelled_by: label == \"\" ? null : &lbl) } }\n",
        "",
    );
    assert_eq!(lint(&good_handle, "invalid_a11y_relation_ref"), None);

    // 4. overlay_dismiss_deadlock catches duplicate simultaneous close parts, allows mutually exclusive branches and close actions.
    let dup_close = check(
        "export component Sheet() wraps headless::Dialog { col { button as part close; button as part close } }\n",
        "",
    );
    assert_eq!(
        lint(&dup_close, "overlay_dismiss_deadlock"),
        Some(Severity::Warning)
    );
    let branch_close = check(
        "export component Sheet(alt: Bool) wraps headless::Dialog { col { if alt { button as part close } else { button as part close } } }\n",
        "",
    );
    assert_eq!(lint(&branch_close, "overlay_dismiss_deadlock"), None);
    let good_portal = check(
        "export component App(open: Bool) { stack &host @portal_host(space: .surface, clip: .surface, modal: .surface) { box(open: open) @portal(to: &host) { button { on press => emit close_it() } } } }\naction close_it()\n",
        "",
    );
    assert_eq!(lint(&good_portal, "overlay_dismiss_deadlock"), None);

    // 5. Strengthened empty_stretch_in_fit catches spacer(1fr) in .fit or unstretched auto row, stays quiet with w: .fill or skin w: .fill.
    let bad_toolbar = check(
        "export component App() { col(w: 1fr) { row { text(\"Menu\"); spacer(1fr); text(\"Cmd\") } } }\n",
        "",
    );
    assert_eq!(
        lint(&bad_toolbar, "empty_stretch_in_fit"),
        Some(Severity::Warning)
    );
    let good_toolbar = check(
        "skin Bar { w: .fill }\nexport component App() { col(w: 1fr) { row(skin: Bar) { text(\"Menu\"); spacer(1fr); text(\"Cmd\") } } }\n",
        "",
    );
    assert_eq!(lint(&good_toolbar, "empty_stretch_in_fit"), None);
    let good_stretched_col = check(
        "export component App() { col(w: 1fr, align_x: .stretch) { row { text(\"Menu\"); spacer(1fr); text(\"Cmd\") } } }\n",
        "",
    );
    assert_eq!(lint(&good_stretched_col, "empty_stretch_in_fit"), None);
}

#[test]
fn closed_builtin_dot_enums_reject_invalid_cases_and_suggest_typos() {
    let bad_between = check(
        "export component App() { row(w: .fill, align_x: .between) }\n",
        "",
    );
    assert!(
        bad_between
            .diagnostics
            .iter()
            .any(|d| d.code == "E205" && d.message.contains(".space_between")),
        "{:#?}",
        bad_between.diagnostics
    );
    for source in [
        "export component App() { row(blend_mode: .invented) }\n",
        "export component App() { text(\"x\", font_style: .oblique) }\n",
        "export component App() { text(\"x\", font_numeric: .random) }\n",
        "export component App() { row(role: .rowgroup) }\n",
        "export component App() { row(w: 100dp) @container(axis: .diagonal) }\n",
        "keyframes f { to { opacity: 0.0 } }\nexport component App() { row @animation(frames: f, duration: 100ms, direction: .sideways, track: \"f\") }\n",
    ] {
        let out = check(source, "");
        assert!(
            out.diagnostics
                .iter()
                .any(|d| d.code == "E205" && d.severity == Severity::Error),
            "expected E205 for:\n{source}\ngot: {:#?}",
            out.diagnostics
        );
    }
    let valid = check(
        r#"
keyframes f { to { opacity: 0.0 } }
export component App() {
    row(w: 100dp, align_x: .space_between, role: .column_header, cursor: .col_resize, blend_mode: .dst_in)
        @container(axis: .inline)
        @animation(frames: f, duration: 100ms, direction: .alternate, track: "f")
    {
        text("ok", font_style: .italic, font_numeric: .tabular, visible_chars_mode: .after_shaping)
    }
}
"#,
        "",
    );
    assert!(
        valid
            .diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error),
        "{:#?}",
        valid.diagnostics
    );
}

fn assert_lint_count(source: &str, rule: &str, count: usize) {
    let output = check(source, "");
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    assert_eq!(
        output
            .diagnostics
            .iter()
            .filter(|item| item.code == rule)
            .count(),
        count,
        "{source}\n{:#?}",
        output.diagnostics,
    );
}

#[test]
fn virtual_extent_owns_the_row_axes_but_eager_rows_and_nested_viewports_keep_their_checks() {
    for (axis, options, item_body, count) in [
        (".y", "extent: 24dp", "row { text(\"Row\") }", 0),
        (
            ".both",
            "row_extent: 24dp, col_extent: 60dp",
            "frame { text(\"Cell\") }",
            0,
        ),
        (".y", "extent: 24dp", "VirtualRow()", 0),
        (
            ".y",
            "extent: 24dp",
            "row { scroll_view(h: 80dp) { col } }",
            1,
        ),
    ] {
        assert_lint_count(
            &format!(
                r#"
component VirtualRow() {{ row {{ text("Wrapped row") }} }}
export component App(adapter: VirtualAdapter<Int>) {{
    scroll_view(axis: {axis}, w: 120dp, h: 80dp) {{
        for item in @virtual(adapter, {options}) {{ {item_body} }}
    }}
}}
"#
            ),
            "shrinkable_scroll_child",
            count,
        );
    }
    assert_lint_count(
        "export component App() { scroll_view(h: 80dp) { for item in [1, 2] key item { row } } }",
        "shrinkable_scroll_child",
        1,
    );
}

#[test]
fn scroll_slot_context_follows_named_fills_branches_and_transparent_relays() {
    let definitions = r#"
component Viewport(show: Bool) {
    col {
        scroll_view(w: 100dp, h: 80dp) {
            if show { row(display: .contents) { slot body } } else { slot body }
        }
        col(h: .fit) { slot footer }
    }
}
component Relay(show: Bool) {
    Viewport(show: show) {
        fill body(relay: true) { slot content }
        fill footer(relay: true) { slot footer }
    }
}
component Transparent() { row(display: .contents) { slot } }
component Wrap(...root: Props<Layout>) { col(...root) { slot } }
component Forward(...root: Props<Layout>) {
    Wrap(...root) { fill(relay: true) { slot } }
}
component LockDisplay(...root: Props<Layout>) {
    col(...root, display: .auto, h: .fit) { slot }
}
"#;
    for (content, count) in [
        (
            "Relay(show: show) { fill content { col }; fill footer { col } }",
            1,
        ),
        (
            "Relay(show: show) { fill content { col(h: .fit) }; fill footer { col } }",
            0,
        ),
        ("scroll_view(h: 80dp) { Transparent() { col } }", 1),
        (
            "scroll_view(h: 80dp) { Wrap(display: .contents) { col } }",
            1,
        ),
        (
            "scroll_view(axis: .x, w: 80dp) { Forward(display: .contents) { col(h: 20dp) } }",
            1,
        ),
        (
            "scroll_view(axis: .x, w: 80dp) { Forward(display: .contents) { col(w: .fit) } }",
            0,
        ),
        (
            "scroll_view(h: 80dp) { LockDisplay(display: .contents) { col } }",
            0,
        ),
    ] {
        assert_lint_count(
            &format!("{definitions}\nexport component App(show: Bool) {{ {content} }}"),
            "shrinkable_scroll_child",
            count,
        );
    }
}

#[test]
fn scroll_sizing_resolves_axis_overrides_skins_ratios_and_minima() {
    let definitions = r#"
skin FitBlock { h: .fit }
skin AutoBlock { h: .auto }
skin Ratio { w: 100dp; aspect_ratio: 2.0 }
skin SpreadRatio { ...Ratio }
skin ClearRatio { aspect_ratio: null }
skin SpreadClearRatio { ...Ratio; aspect_ratio: null }
component Skinned(...root: Props<Layout, Paint>) { col(skin: AutoBlock, ...root) }
component Pre(...root: Props<Layout>) { col(h: .fit, ...root) }
component Lock(...root: Props<Layout>) { col(...root, h: .fit) }
component Chain(...root: Props<Layout>) { Lock(...root) }
component LockInline(...root: Props<Layout>) { col(...root, w: .fit) }
component LockBoth(...root: Props<Layout>) { col(...root, size: .fit) }
component RatioBox(...root: Props<Layout>) { col(w: 80dp, ...root, aspect_ratio: 2.0) }
"#;
    for (axis, content, count) in [
        ("y", "Pre(h: .auto)", 1),
        ("y", "Pre(size: .auto)", 1),
        ("y", "Lock(h: .auto)", 0),
        ("y", "Chain(size: .auto)", 0),
        ("both", "LockInline(size: .auto)", 1),
        ("both", "LockBoth(size: .auto)", 0),
        ("y", "Skinned(skin: FitBlock)", 0),
        ("y", "Skinned(skin: FitBlock, h: .auto)", 1),
        ("y", "RatioBox()", 0),
        ("y", "RatioBox(w: .fit)", 1),
        ("y", "col(skin: Ratio)", 0),
        ("y", "Skinned(skin: SpreadRatio)", 0),
        ("y", "Skinned(skin: [Ratio, AutoBlock])", 0),
        ("y", "Skinned(skin: [Ratio, ClearRatio])", 1),
        ("y", "Skinned(skin: [ClearRatio, Ratio])", 0),
        ("y", "col(skin: SpreadClearRatio)", 1),
        ("y", "col(skin: Ratio, aspect_ratio: null)", 1),
        ("y", "Skinned(skin: Ratio, aspect_ratio: null)", 1),
        (
            "y",
            "Skinned(skin: [Ratio, ClearRatio], aspect_ratio: 2.0)",
            0,
        ),
        ("y", "col(h: flex_fit(1.0))", 1),
        ("y", "col(h: clamp(max(0px, 0dp), 1fr, .unbounded))", 1),
        ("y", "col(h: clamp(max(2px, 0px), 1fr, .unbounded))", 0),
        ("y", "col(h: clamp(max(0px, minimum), 1fr, .unbounded))", 0),
    ] {
        assert_lint_count(
            &format!(
                "{definitions}\nexport component App(minimum: Length) {{ scroll_view(axis: .{axis}, w: 100dp, h: 80dp) {{ {content} }} }}"
            ),
            "shrinkable_scroll_child",
            count,
        );
    }
}

#[test]
fn nested_control_lint_respects_fills_and_part_delegation_and_detects_composite_targets() {
    let definitions = r#"
component Face(...root: Props<Paint>) {
    row(...root) {
        row as export part face { slot inside }
        slot sibling
    }
}
component Delegate() wraps headless::Button {
    Face() as part trigger = face {
        fill inside(relay: true) { slot inside }
        fill sibling(relay: true) { slot sibling }
    }
}
component DefaultAction() { row { slot { button } } }
component ReplaceDefault() { DefaultAction() { text("Passive") } }
component Group() wraps headless::CheckboxGroup {
    col(value: [1u64]) { row(item_key: 1u64) as part item }
}
"#;
    for (content, count) in [
        (
            "Delegate() { fill inside { button }; fill sibling { button } }",
            1,
        ),
        (
            "Delegate() { fill inside { text(\"Caption\") }; fill sibling { button } }",
            0,
        ),
        ("button { DefaultAction() { text(\"Passive\") } }", 0),
        ("button { ReplaceDefault() }", 0),
        ("button { DefaultAction() }", 1),
        ("button { Group() }", 1),
        (
            "button { radio_group(value: 1u64) { row(item_key: 1u64) as part item } }",
            1,
        ),
        (
            "button { row(focus_mode: .all) { on press => emit self::act() } }",
            1,
        ),
        ("toolbar { button }", 0),
    ] {
        assert_lint_count(
            &format!("{definitions}\nexport component App() {{ event act()\n {content} }}"),
            "nested_interactive_control",
            count,
        );
    }
}

#[test]
fn nested_control_lint_uses_explicit_native_and_slot_triggers() {
    let definitions = r#"
component Action() wraps headless::Button {
    row {
        slot action(part: trigger) { row }
        slot other
    }
}
component Relay() {
    Action() {
        fill action(relay: true) { slot action }
        fill other(relay: true) { slot other }
    }
}
"#;
    for (content, count) in [
        ("base_button { row as part trigger; row(role: .link) }", 0),
        (
            "base_button { row as part trigger { row(role: .link) }; row(role: .link) }",
            1,
        ),
        ("base_button { base_button { row as part trigger } }", 1),
        ("Action() { fill other { row(role: .link) } }", 0),
        (
            "Action() { fill action { row(role: .link) }; fill other { button } }",
            0,
        ),
        (
            "Action() { fill action { row { row(role: .link) } }; fill other { button } }",
            1,
        ),
        (
            "Relay() { fill action { row { button } }; fill other { button } }",
            1,
        ),
    ] {
        assert_lint_count(
            &format!("{definitions}\nexport component App() {{ {content} }}"),
            "nested_interactive_control",
            count,
        );
    }
}

#[test]
fn nested_control_lint_only_inherits_choice_ownership_within_items() {
    for (controller, tag, value) in [
        ("CheckboxGroup", "checkbox_group", "[1u64]"),
        ("RadioGroup", "radio_group", "1u64"),
        ("ToggleGroup", "toggle_group", "[1u64]"),
    ] {
        let definitions = format!(
            r#"
component Group() wraps headless::{controller} {{
    col(value: {value}) {{
        row(item_key: 1u64) as part item {{ slot content }}
        slot other
    }}
}}
"#
        );
        for (content, count) in [
            (
                format!(
                    "{tag}(value: {value}) {{ row(item_key: 1u64) as part item {{ button }} }}"
                ),
                1,
            ),
            (
                format!(
                    "{tag}(value: {value}) {{ col {{ row(item_key: 1u64) as part item; button }} }}"
                ),
                0,
            ),
            (
                "Group() { fill content { button }; fill other { button } }".into(),
                1,
            ),
            ("Group() { fill other { button } }".into(), 0),
        ] {
            assert_lint_count(
                &format!("{definitions}\nexport component App() {{ {content} }}"),
                "nested_interactive_control",
                count,
            );
        }
    }
}
