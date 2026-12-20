use fret_compiler::{CompileOptions, CompileOutput, MemoryPackageFs, Severity, compile_package};

fn check(source: &str, lints: &str) -> CompileOutput {
    check_package(source, lints, "app", true)
}

fn check_package(source: &str, lints: &str, role: &str, rtl_locale: bool) -> CompileOutput {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "ui/src/keys.fret",
        "@fret(1)\nexport type EntityKey = RowKey\n",
    );
    let i18n = if rtl_locale {
        "[i18n]\ncanonical = 'locales/en-US.ftl'\nlocales = ['en-US', 'az-Arab']\n"
    } else {
        ""
    };
    fs.insert_text(
        "ui/fret.toml",
        format!(
            r#"
[package]
name = 'ui'
version = '1.0.0'
role = '{role}'
entry = 'src/main.fret'
{i18n}
[lints]
{lints}
"#
        ),
    );
    if rtl_locale {
        fs.insert_text("ui/locales/en-US.ftl", "");
        fs.insert_text("ui/locales/az-Arab.ftl", "");
    }
    let source = format!("@fret(1)\n{source}");
    let parsed = fret_syntax::parse(&source);
    assert!(parsed.is_ok(), "{source}\n{:#?}", parsed.diagnostics());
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
fn fixed_virtual_row_extent_checks_only_bare_vertical_literals() {
    let source = r#"
tokens Density as density { row: Length = 1.5rem }
fn row_extent() -> Length = 1.5rem
export component App(adapter: VirtualAdapter<Int>, step: Length = 1.5rem, height: Number = 24.0) {
    col {
        scroll_view(w: 120dp, h: 80dp, axis: .y) {
            for item in @virtual(adapter, extent: (24dp)) { frame }
        }
        scroll_view(w: 120dp, h: 80dp, axis: .x) {
            for item in @virtual(adapter, extent: 24dp) { frame }
        }
        scroll_view(w: 120dp, h: 80dp, axis: .row) {
            for item in @virtual(adapter, extent: 24dp) { frame }
        }
        scroll_view(w: 120dp, h: 80dp, axis: .both) {
            for item, (r, c) in @virtual(adapter, row_extent: 24px, col_extent: 48dp) { frame }
        }
        tree_view(row_height: 24)
        tree_view(row_height: 24.0)
        tree_view(row_height: height)
    }
}
"#;
    let rule = "fixed_virtual_row_extent";
    expect_warnings(source, rule, 4);
    for extent in [
        "1.5rem",
        "$density.row",
        "step",
        "row_extent()",
        "24dp * $view.text_a11y_scale",
    ] {
        let clean = source
            .replace("(24dp)", extent)
            .replace("24px", extent)
            .replace("row_height: 24.0", "row_height: height")
            .replace("row_height: 24", "row_height: height");
        expect_warnings(&clean, rule, 0);
    }
}

#[test]
fn nested_scroll_missing_overscroll_checks_lexical_ancestors_and_attached_skins() {
    expect_warnings(
        r#"
skin Contained { overscroll: .contain }
skin Inherited { ...Contained }
skin Exhaustive(pass: Bool) {
    when pass { overscroll: .propagate }
    when !pass { overscroll: .contain }
}
skin Partial(pass: Bool) {
    when pass { overscroll: .contain }
}
component Separate() { scroll_view(w: 80dp, h: 80dp) }
export component App(show: Bool) {
    col {
        scroll_view(w: 240dp, h: 180dp) {
            scroll_view(w: 80dp, h: 80dp)
            if show { col(h: .fit) { scroll_view(w: 80dp, h: 80dp) } }
            scroll_view(w: 80dp, h: 80dp, overscroll: .propagate)
            scroll_view(w: 80dp, h: 80dp, skin: Inherited)
            scroll_view(w: 80dp, h: 80dp, skin: Exhaustive(pass: show))
            scroll_view(w: 80dp, h: 80dp, skin: Partial(pass: show))
            Separate()
        }
        scroll_view(w: 80dp, h: 80dp)
    }
}
"#,
        "nested_scroll_missing_overscroll",
        3,
    );
}

#[test]
fn rtl_mirrored_rotated_icon_checks_inline_and_attached_rotations() {
    expect_warnings(
        r#"
skin Rotated { rotate: -45deg }
skin Paired { ...Rotated; when .rtl { rotate: 45deg } }
skin RtlOnly { when .rtl { rotate: 0deg } }
skin Unpaired { when .hover || .rtl { rotate: 90deg } }
skin Mirrored { mirror_rtl: true; rotate: 0.25turn }
skin HighContrastOnlyRtl {
    rotate: 90deg
    when .rtl && .high_contrast { rotate: -90deg }
}
export component App(angle: Angle = 45deg, show: Bool = false) {
    row {
        icon(mirror_rtl: true, rotate: 90deg)
        icon(mirror_rtl: true) { when .hover { rotate: -90deg } }
        icon(mirror_rtl: true, skin: Rotated)
        icon(mirror_rtl: true, skin: Unpaired)
        icon(skin: Mirrored)
        icon(mirror_rtl: false, skin: Mirrored)
        icon(mirror_rtl: true, rotate: 1rad)
        icon(mirror_rtl: true, rotate: 0deg)
        icon(mirror_rtl: true, rotate: 180deg)
        icon(mirror_rtl: true, rotate: -180deg)
        icon(mirror_rtl: true, rotate: -0.5turn)
        icon(mirror_rtl: true, rotate: angle)
        icon(mirror_rtl: false, rotate: 90deg)
        icon(mirror_rtl: true, skin: Paired)
        icon(mirror_rtl: true, rotate: 90deg, skin: RtlOnly)
        icon(mirror_rtl: true, skin: Rotated) { when .rtl { transform: { rotate: 45deg } } }
        icon(mirror_rtl: true, skin: Rotated, rotate: 0deg)
        icon(mirror_rtl: true, rotate: 45deg) {
            when .rtl && show { rotate: -45deg }
        }
        icon(mirror_rtl: true, skin: HighContrastOnlyRtl)
        icon(mirror_rtl: true, rotate: 45deg) {
            when .rtl && show { rotate: -45deg }
            when .rtl && !show { rotate: -30deg }
        }
    }
}
"#,
        "rtl_mirrored_rotated_icon",
        8,
    );
}

#[test]
fn formatted_row_keys_can_alias_retained_state_even_in_singleton_loops() {
    expect_warnings(
        r#"
struct Item { id: RowKey }
component Draft() {
    state draft: String = ""
    text(draft)
}
component Wrapper() { row { Draft() } }
export component App(owner: RowKey, label: String, rows: List<Item>, ids: List<RowKey>) {
    state current: RowKey = owner
    let alias = current
    col {
        for tag in [label] key f"{alias}:{tag}" { Draft() }
        for identity in [owner] key f"{identity}:{label}" { Wrapper() }
        for item in rows key f"row:{item.id}" { text_input() }
        for id in ids key f"{id}" { Draft() }
        for value in [label] key f"{owner}:{value}" { text_area() }
    }
}
"#,
        "duplicate_or_shadowed_key",
        5,
    );
    expect_warnings(
        r#"
component Editor() { text_input() }
export component App(owner: RowKey, label: String, row_key: String) {
    col {
        for identity in [owner] key identity {
            for accepted in [label] key accepted { Editor() }
        }
        for identity in [owner] key f"{identity}:{label}" { text(label) }
        for identity in [row_key] key f"row:{identity}" { Editor() }
    }
}
"#,
        "duplicate_or_shadowed_key",
        0,
    );
}

#[test]
fn formatted_row_keys_follow_local_and_imported_aliases() {
    for (types, element, binder, key) in [
        (
            "type ItemId = RowKey\nstruct Item { id: ItemId }",
            "Item",
            "item",
            "item.id",
        ),
        (
            r#"import { EntityKey } from "./keys.fret""#,
            "EntityKey",
            "id",
            "id",
        ),
        (
            r#"import { EntityKey } from "./keys.fret"
struct Row { id: EntityKey }
type Entry = Row"#,
            "Entry",
            "row",
            "row.id",
        ),
        (
            r#"import { EntityKey as RowKey } from "./keys.fret""#,
            "RowKey",
            "id",
            "id",
        ),
    ] {
        expect_warnings(
            &format!(
                r#"{types}
export component App(rows: List<{element}>) {{
    col {{ for {binder} in rows key f"{{{key}}}" {{ text_input() }} }}
}}"#
            ),
            "duplicate_or_shadowed_key",
            1,
        );
    }
}

#[test]
fn formatted_keys_ignore_shadowed_row_key_and_string_aliases() {
    expect_warnings(
        r#"
struct RowKey { label: String }
type Label = String
export component App(rows: List<RowKey>, labels: List<Label>) {
    col {
        for row in rows key f"{row.label}" { text_input() }
        for label in labels key f"{label}" { text_input() }
    }
}
"#,
        "duplicate_or_shadowed_key",
        0,
    );
}

#[test]
fn duplicate_or_shadowed_key_tracks_ancestors_and_feasible_siblings() {
    expect_warnings(
        r##"
enum Mode { A, B }
component Forward(...root: Props<Layout>) { row(...root) }
export component App(show: Bool, mode: Mode, dynamic: String) {
    col(key: "ancestor") {
        row { if show { Forward(key: "ancestor") } }
        row(key: "direct")
        row(key: "direct")
        if show { row(key: "branch") } else { row(key: "branch") }
        row(key: "branch")
        if show { row(key: "complementary") }
        if !show { row(key: "complementary") }
        if false { row(key: "never") }
        row(key: "never")
        if mode == .A { row(key: "discrete") }
        if mode == .B { row(key: "discrete") }
        match show {
            true => { row(key: "arm") }
            false => { row(key: "arm") }
        }
        row { frame(key: "different_parent") }
        row { frame(key: "different_parent") }
        for item in ["a", "b"] key item { row(key: item) }
        for i in [1, 2] key "same" { text(f"{i}") }
        frame(key: "outside")
        for i in ["a", "b"] key i { frame(key: "outside") }
        frame(key: r#"rawkey"#)
        frame(key: "rawkey")
        row(key: dynamic)
        row(key: dynamic)
        row(item_key: "item")
        row(item_key: "item")
    }
}
"##,
        "duplicate_or_shadowed_key",
        6,
    );
}

fn expect_warnings(source: &str, rule: &str, expected: usize) {
    let output = check(source, "");
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    let warnings = output
        .diagnostics
        .iter()
        .filter(|diag| diag.code == rule)
        .collect::<Vec<_>>();
    assert_eq!(warnings.len(), expected, "{warnings:#?}");
    assert!(
        warnings
            .iter()
            .all(|diag| diag.severity == Severity::Warning && diag.span.is_some())
    );
}

#[test]
fn craft_lints_have_precise_triggers_and_respect_the_manifest() {
    for (rule, bad, clean) in [
        (
            "large_px_layout_literal",
            "export component App() { row(w: clamp(3px, .fit, 60dp), border: { width: 2px, color: #fff }) }",
            "export component App() { row(w: clamp(3dp, .fit, 60dp), radius: 2px, border: { width: 1px, color: #fff }) }",
        ),
        (
            "hover_overrides_selection_state",
            "skin Paint { when .checked { border: { color: #fff } }; when .hover { border_color: #000 } }\nexport component App() { frame(skin: Paint) }",
            "skin Paint { when .checked { border_color: #fff; when .hover { border_color: #aaa } }; when .hover && !.checked { border_color: #000 } }\nexport component App() { frame(skin: Paint) }",
        ),
        (
            "non_hc_disabled_dashed_border",
            "skin Disabled { when .disabled { border_style: .dashed } }\nexport component App() { frame(skin: Disabled) }",
            "skin Disabled { border_style: .dashed; when .disabled { when .high_contrast { border_style: .dashed } } }\nexport component App() { frame(skin: Disabled) }",
        ),
        (
            "string_semantic_prop",
            "type Text = String\nexport component App(tone: Text = \"Normal\") { text(tone) }",
            "export enum Tone { Normal, Muted }\nexport component App(tone: Tone = .Normal, title: String = \"Name\") { text(title) }",
        ),
        (
            "manual_rtl_scale_flip_on_icon",
            "export component App() { icon { when .rtl { transform: { scale_x: -1.0 } } } }",
            "export component App() { row { icon(mirror_rtl: true); frame { when .rtl { transform: { scale_x: -1.0 } } } } }",
        ),
        (
            "deprecated_aria_hidden_prop",
            "export component App() { frame(aria_hidden: true) }",
            "export component App(hidden: Bool) { row { frame(aria_hidden: hidden); frame(a11y: .decorative) } }",
        ),
        (
            "stretched_text_leaf",
            "export component App() { row { text(\"Label\", self_align_y: .stretch) } }",
            "export component App() { row { text(\"Details\", self_align_y: .stretch, max_lines: 2) } }",
        ),
    ] {
        for (level, expected) in [
            ("allow", None),
            ("warn", Some(Severity::Warning)),
            ("deny", Some(Severity::Error)),
        ] {
            let output = check(bad, &format!("{rule} = '{level}'"));
            assert_eq!(
                lint(&output, rule),
                expected,
                "{rule}: {:?}",
                output.diagnostics
            );
            assert_eq!(
                output.fretb.is_some(),
                level != "deny",
                "{rule}: {:?}",
                output.diagnostics
            );
        }
        let output = check(clean, &format!("{rule} = 'deny'"));
        assert_eq!(
            lint(&output, rule),
            None,
            "{rule}: {:?}",
            output.diagnostics
        );
        assert!(output.fretb.is_some(), "{rule}: {:?}", output.diagnostics);
    }
}

#[test]
fn layout_px_lint_follows_spacer_arguments_and_value_branches() {
    let rule = "large_px_layout_literal";
    let source = r#"
export component App(width: Length) {
    row {
        spacer(12px)
        frame(w: width == 10px ? 1px : 2px)
        frame(h: width == 10px ? 3dp : 8px, border: { width: 2px })
    }
}
"#;
    let output = check(source, &format!("{rule} = 'warn'"));
    assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
    let literals: Vec<_> = output
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == rule)
        .map(|diagnostic| {
            let (start, end) = diagnostic.span.unwrap();
            &source[(start as usize - "@fret(1)\n".len())..(end as usize - "@fret(1)\n".len())]
        })
        .collect();
    assert_eq!(literals, ["12px", "8px"]);
}

#[test]
fn hover_lint_combines_skin_and_inline_rules_and_resolves_boolean_overlap() {
    let rule = "hover_overrides_selection_state";
    let source = r#"
skin Selection { when .selected || .checked { border_color: #fff } }
export component App(enabled: Bool) {
    row {
        frame(skin: Selection) {
            when !(!.hover || .disabled) { border_top: { color: #000 } }
        }
        frame {
            when .selected && enabled { bg: #fff }
            when .hover && !enabled { bg: #000 }
        }
        frame(skin: Selection) {
            when .hover && !(.selected || .checked) { border_top_color: #000 }
        }
        frame {
            when .selected { border_start_color: #fff }
            when .hover { border_end_color: #000 }
        }
    }
}
"#;
    let output = check(source, &format!("{rule} = 'warn'"));
    assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
    let diagnostics: Vec<_> = output
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == rule)
        .collect();
    assert_eq!(diagnostics.len(), 1, "{:?}", output.diagnostics);
    assert!(diagnostics[0].message.contains("`border_top`"));
}

#[test]
fn dashed_border_lint_recognizes_real_contrast_guards_and_border_records() {
    let rule = "non_hc_disabled_dashed_border";
    let source = r#"
skin Contrast {
    border_style: .dashed
    when !(!.disabled || !.high_contrast) { border_start: { style: .dashed } }
}
export component App(contrast: Bool) {
    row {
        frame(skin: Contrast)
        frame { when .disabled && $env.prefers_high_contrast { border: { style: .dashed } } }
        frame { when .disabled && contrast { border_start: { style: .dashed } } }
        frame { when .disabled && !.high_contrast { border: { style: .dashed } } }
    }
}
"#;
    let output = check(source, &format!("{rule} = 'warn'"));
    assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
    assert_eq!(
        output
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == rule)
            .count(),
        2,
        "{:?}",
        output.diagnostics
    );
}

#[test]
fn semantic_prop_lint_resolves_generic_alias_arguments() {
    let rule = "string_semantic_prop";
    let output = check(
        r#"
type Choice<T> = T
export enum Mode { Normal }
export component App(tone: Choice<String>, variant: Choice<Mode>) { text(tone) }
"#,
        &format!("{rule} = 'warn'"),
    );
    assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
    let diagnostics: Vec<_> = output
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == rule)
        .collect();
    assert_eq!(diagnostics.len(), 1, "{:?}", output.diagnostics);
    assert!(diagnostics[0].message.contains("`tone`"));
}

#[test]
fn rtl_flip_lint_resolves_a_reusable_skin_at_the_icon_host() {
    let rule = "manual_rtl_scale_flip_on_icon";
    let output = check(
        r#"
skin Glyph { when .rtl { scale_x: -1.0 } }
skin Inherited { ...Glyph }
export component App() {
    row {
        frame(skin: Glyph)
        icon(skin: Inherited)
        icon(mirror_rtl: true)
    }
}
"#,
        &format!("{rule} = 'warn'"),
    );
    assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
    assert_eq!(
        output
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == rule)
            .count(),
        1,
        "{:?}",
        output.diagnostics
    );
}

#[test]
fn text_stretch_lint_distinguishes_conditional_vertical_stretch_from_column_cross_axis() {
    let rule = "stretched_text_leaf";
    let output = check(
        r#"
skin Stretch { when .hover { self_cross_align: .stretch } }
export component App() {
    col {
        text("Horizontal", self_align: .stretch)
        text("Conditional", skin: Stretch)
        row {
            text("Inline") { when .hover { self_align_y: .stretch } }
            text("Skin", skin: Stretch)
            text("Cross", self_cross_align: .stretch)
            text("Multiline", max_lines: 2) { when .hover { self_cross_align: .stretch } }
        }
    }
}
"#,
        &format!("{rule} = 'warn'"),
    );
    assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
    assert_eq!(
        output
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == rule)
            .count(),
        3,
        "{:?}",
        output.diagnostics
    );
}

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
        (
            "layout",
            "fixed_height_text_leaf",
            "export component App() { text(\"Label\", h: 24dp) }",
        ),
        (
            "layout",
            "unaligned_sized_container",
            "export component App() { button(h: 32dp) { text(\"Label\") } }",
        ),
        (
            "a11y",
            "stale_change_prop_emit",
            "export component App(value: String) { event changed(String); text_input(value: value) { on change(next) => emit self::changed(value) } }",
        ),
        (
            "a11y",
            "unprojected_control_pseudo",
            "export component App() { row { when .checked { bg: #fff } } }",
        ),
        (
            "a11y",
            "dead_disabled_child_color",
            "export component App() { button { when .disabled { color: #666 }; text(\"Label\", color: #fff) } }",
        ),
        (
            "a11y",
            "clipped_fixed_dp_text_container",
            "export component App() { row(h: 24dp, overflow: .clip) { text(\"Label\") } }",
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
            "layout",
            "stacked_frame_control_children",
            "export component App() { listbox { text(\"One\"); text(\"Two\") } }",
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
        let conflict = check(source, &format!("{group} = 'forbid'\n{code} = 'allow'"));
        assert!(
            conflict
                .diagnostics
                .iter()
                .any(|d| d.code == "E608" && d.message.contains(code))
        );
        let forbid = check(source, &format!("{group} = 'forbid'"));
        assert_eq!(
            lint(&forbid, code),
            Some(Severity::Error),
            "{code}: {:#?}",
            forbid.diagnostics
        );
    }
}

#[test]
fn frame_control_lint_reports_direct_unpositioned_siblings() {
    const RULE: &str = "stacked_frame_control_children";
    for node in [
        r#"listbox { button { text("Prev") }; text("Val"); button { text("Next") } }"#,
        r#"slider { text("Start"); text("End") }"#,
        r#"switch { text("Label"); row }"#,
    ] {
        let output = check(&format!("export component App() {{ {node} }}"), "");
        assert!(output.fretb.is_some(), "{node}: {:#?}", output.diagnostics);
        assert_eq!(lint(&output, RULE), Some(Severity::Warning));
        let diagnostic = output
            .diagnostics
            .iter()
            .find(|item| item.code == RULE)
            .unwrap();
        assert_eq!(
            diagnostic.suggestion.as_deref(),
            Some("wrap the children in `row` or `col`, or position them explicitly")
        );
    }
}

#[test]
fn frame_control_lint_respects_explicit_layout_and_positioning() {
    const RULE: &str = "stacked_frame_control_children";
    for node in [
        r#"listbox { row { button { text("Prev") }; text("Val"); button { text("Next") } } }"#,
        r#"slider { text("Start", offset_x: 4dp); text("End", inset_end: 2dp) }"#,
        r#"slider { row as part track; row as part fill; row as part thumb }"#,
        r#"switch { text("Resting"); text("Hidden", display: .none) }"#,
        r#"switch { if show { text("First") } else { text("Second") } }"#,
        r#"stack { row; row }"#,
        r#"hud_layer { row; row }"#,
        r#"menu_bar { row; row }"#,
        r#"toast_viewport { row; row }"#,
        r#"dialog { row; row }"#,
        r#"popover { row; row }"#,
        r#"tooltip { row; row }"#,
        r#"menu { row; row }"#,
        r#"drawer { row; row }"#,
        r#"sheet { row; row }"#,
    ] {
        let output = check(
            &format!("export component App(show: Bool = true) {{ {node} }}"),
            "",
        );
        assert!(output.fretb.is_some(), "{node}: {:#?}", output.diagnostics);
        assert_eq!(
            lint(&output, RULE),
            None,
            "{node}: {:#?}",
            output.diagnostics
        );
    }
    let frame = check("export component App() { frame { row; col } }", "");
    assert_eq!(lint(&frame, RULE), None);
    assert!(frame.diagnostics.iter().any(|item| item.code == "E301"));
}

#[test]
fn frame_control_lint_accounts_for_controller_managed_parts() {
    let viewport = r#"
        scroll_view &shelf(key: "shelf", axis: .y, w: 280px, h: 140px) as export part viewport {
            row &chart(key: "chart", w: 280px, h: 420px)
        }
    "#;
    let track = r#"
        row &latitude(key: "latitude", w: 12px) as export part track {
            row(key: "latitude-grip", w: 8px) as export part thumb
        }
    "#;
    let slides = "row as part slide; col as part slide";
    let panels = r#"row(item_key: "one") as part panel; col(item_key: "two") as part panel"#;
    let states = r#"text("Loading") as part loading; text("Empty") as part empty"#;
    for (node, warns) in [
        (
            format!("scroll_bar(w: 280px, h: 140px) {{ {viewport}{track} }}"),
            false,
        ),
        (format!("scroll_bar {{ {track}text(\"Label\") }}"), true),
        (format!("carousel {{ {slides} }}"), false),
        (
            format!("carousel(slides_per_page: 1) {{ {slides} }}"),
            false,
        ),
        (format!("carousel(slides_per_page: 2) {{ {slides} }}"), true),
        (format!("carousel {{ {slides}; text(\"Label\") }}"), true),
        (
            "carousel { for i in [1, 2] key i { row as part slide } }".into(),
            false,
        ),
        (format!("tabs {{ {panels} }}"), false),
        (format!("tabs {{ {panels}; text(\"Label\") }}"), true),
        (format!("combobox {{ {states} }}"), false),
        (format!("combobox {{ {states}; text(\"Label\") }}"), true),
        (
            "select(open: true) { row as part trigger; col as part content }".into(),
            false,
        ),
    ] {
        assert_frame_control_lint(&node, warns);
    }
}

#[test]
fn frame_control_lint_composes_branches_loops_and_contents() {
    for (node, warns) in [
        (r#"listbox { text("A"); if show { text("B") } }"#, true),
        (
            r#"listbox { if show { text("A"); text("B") } else { text("C") } }"#,
            true,
        ),
        (
            r#"listbox { if show { text("A") } else { text("B") } }"#,
            false,
        ),
        (
            r#"listbox { match show { true => { text("A") } false => { text("B") } } }"#,
            false,
        ),
        (
            r#"listbox { text("A"); match show { true => { text("B") } false => {} } }"#,
            true,
        ),
        (
            r#"listbox { for i in [1, 2] key i { text(f"{i}") } }"#,
            true,
        ),
        (r#"listbox { for i in [1] key i { text(f"{i}") } }"#, false),
        (
            r#"listbox { for i in [1, 2] key i { text(f"{i}", offset_x: 4dp) } }"#,
            false,
        ),
        (
            r#"listbox { col(display: .contents) { text("A"); text("B") } }"#,
            true,
        ),
        (
            r#"listbox { text("A"); col(display: .contents) { text("B") } }"#,
            true,
        ),
        (
            r#"listbox { col(display: .contents) { row { text("A"); text("B") } } }"#,
            false,
        ),
        (
            r#"listbox { col(display: .none) { text("A"); text("B") } }"#,
            false,
        ),
    ] {
        assert_frame_control_lint(node, warns);
    }
}

#[test]
fn frame_control_lint_uses_resolved_static_self_alignment() {
    for (node, warns) in [
        (
            "listbox { row(self_align_x: .start); row(self_align_x: .end) }",
            false,
        ),
        (
            "listbox { row(self_align_y: .start); row(self_align: .end) }",
            false,
        ),
        (
            "listbox { row(skin: End); row(self_align_y: .start) }",
            false,
        ),
        (
            "listbox { row(skin: End, self_align_y: .start); row(self_align: .start) }",
            true,
        ),
        (
            "listbox { row(self_align_x: .start); row(self_align_x: .start) }",
            true,
        ),
        (
            "listbox { row(self_align_y: .auto); row(self_align: .auto) }",
            true,
        ),
        (
            "listbox { row(self_align_x: .start); row(self_align_y: .end) }",
            true,
        ),
        (
            "listbox { row(self_align_x: .start); if show { row(self_align_x: .end) } else { row(self_align_x: .start) } }",
            true,
        ),
        (
            "listbox { row(self_align_x: .start); if show { row(self_align_x: .end) } }",
            false,
        ),
    ] {
        assert_frame_control_lint(node, warns);
    }
}

#[track_caller]
fn assert_frame_control_lint(node: &str, warns: bool) {
    let output = check(
        &format!(
            "skin End {{ self_align: .end }}\nexport component App(show: Bool = true) {{ {node} }}"
        ),
        "",
    );
    assert!(output.fretb.is_some(), "{node}: {:#?}", output.diagnostics);
    assert_eq!(
        lint(&output, "stacked_frame_control_children"),
        warns.then_some(Severity::Warning),
        "{node}: {:#?}",
        output.diagnostics
    );
}

#[test]
fn min_max_dimensions_suggest_the_single_axis_sizing_slot() {
    for (property, suggestion) in [
        ("min_w", "use `w: clamp(min, preferred, max)` instead"),
        ("max_w", "use `w: clamp(min, preferred, max)` instead"),
        ("min_h", "use `h: clamp(min, preferred, max)` instead"),
        ("max_h", "use `h: clamp(min, preferred, max)` instead"),
    ] {
        for source in [
            format!("export component App() {{ row({property}: 24dp) }}"),
            format!("export component App() {{ row {{ when .hover {{ {property}: 24dp }} }} }}"),
            format!(
                "skin Wrong {{ {property}: 24dp }}\nexport component App() {{ row(skin: Wrong) }}"
            ),
        ] {
            let output = check(&source, "");
            let diagnostic = output
                .diagnostics
                .iter()
                .find(|item| {
                    item.code == "E205"
                        && item
                            .message
                            .contains(&format!("unknown built-in property `{property}`"))
                })
                .unwrap_or_else(|| panic!("{source}: {:#?}", output.diagnostics));
            assert_eq!(diagnostic.suggestion.as_deref(), Some(suggestion));
            assert!(!diagnostic.message.contains(suggestion));
            assert!(diagnostic.to_string().contains(suggestion));
            assert!(output.fretb.is_none());
        }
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
    for ty in ["String", "String?"] {
        let bad = check(
            &format!(
                "export component App(label: {ty}) {{ col {{ let name = label; row(labelled_by: name) }} }}\n"
            ),
            "",
        );
        assert_eq!(
            lint(&bad, "invalid_a11y_relation_ref"),
            Some(Severity::Warning)
        );
    }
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
    assert_output_lint_count(source, &check(source, ""), rule, count);
}

fn assert_output_lint_count(source: &str, output: &CompileOutput, rule: &str, count: usize) {
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    assert_diagnostic_count(source, output, rule, count);
}

fn assert_diagnostic_count(source: &str, output: &CompileOutput, rule: &str, count: usize) {
    assert_eq!(lint(output, rule), (count > 0).then_some(Severity::Warning));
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
fn fixed_text_height_checks_the_resting_leaf_size_and_preserves_wrapping_boxes() {
    for (properties, count) in [
        ("h: 24dp", 1),
        ("h: 24px, max_lines: 1", 1),
        ("h: 1.5rem", 1),
        ("h: .fill", 1),
        ("h: clamp(12dp, 24dp, 40dp)", 1),
        ("h: clamp(24dp, .fit, 24dp)", 1),
        ("h: clamp(1.5rem, .fit, 1.5rem)", 1),
        ("h: clamp(0dp, tall ? .fill : .fit, .unbounded)", 1),
        ("h: tall ? .fit : 24dp", 1),
        ("skin: Caption", 1),
        ("skin: Caption, h: .fit", 0),
        ("h: .auto", 0),
        ("h: clamp(24dp, .fit, .unbounded)", 0),
        ("w: 80dp", 0),
        ("w: 80dp, h: 60dp, max_lines: 2", 0),
        (
            "w: 80dp, h: 60dp, overflow: .clip, overflow_wrap: .anywhere",
            0,
        ),
        ("w: 80dp, h: 24dp, overflow: .clip, truncate: true", 1),
        (
            "w: 80dp, h: 24dp, overflow: .clip, overflow_wrap: .normal",
            1,
        ),
    ] {
        assert_lint_count(
            &format!(
                "skin Large {{ h: 30dp }}\nskin Caption {{ ...Large }}\nexport component App(tall: Bool) {{ text(\"Caption\", {properties}) }}"
            ),
            "fixed_height_text_leaf",
            count,
        );
    }
    for (properties, count) in [("h: 24dp", 0), ("h: 24dp, truncate: true", 1)] {
        assert_lint_count(
            &format!(r#"export component App() {{ text("Line one\nLine two", {properties}) }}"#),
            "fixed_height_text_leaf",
            count,
        );
    }
}

#[test]
fn sized_control_lint_checks_label_alignment_without_linting_page_structure() {
    for (body, count) in [
        ("button(h: 24dp) { text(\"Save\") }", 1),
        (
            "row(role: .button, h: 32dp, align_y: .stretch) { text(\"Save\") }",
            1,
        ),
        ("col(role: .button, h: 32dp) { text(\"Save\") }", 1),
        (
            "row(role: .button, h: clamp(24dp, .fit, .unbounded)) { text(\"Save\") }",
            1,
        ),
        (
            "row(h: 32dp) { on press => emit save(); text(\"Save\") }",
            1,
        ),
        ("row(skin: Pill) { text(\"New\") }", 1),
        ("button(h: 32dp, align_y: .center) { text(\"Save\") }", 0),
        ("row(role: .button, skin: Centered) { text(\"Save\") }", 0),
        (
            "row(role: .button, h: 32dp) { text(\"Save\", self_align_y: .center) }",
            0,
        ),
        (
            "row(role: .button, h: 32dp) { text(\"Save\", self_align_y: .start); spacer(4dp) }",
            1,
        ),
        (
            "row(role: .button, h: 32dp) { frame(a11y: .decorative); text(\"Save\", self_align_y: .stretch) }",
            1,
        ),
        (
            "row(role: .button, h: 32dp) { text(\"Save\", self_align_y: .end); spacer(4dp) }",
            0,
        ),
        ("row(role: .button, h: 16dp) { text(\"Save\") }", 0),
        ("button(h: clamp(0dp, 16dp, 48dp)) { text(\"Save\") }", 0),
        ("row(role: .button, h: .fit) { text(\"Save\") }", 0),
        ("row(h: 40dp) { text(\"Report title\") }", 0),
        (
            "col(h: 360dp) { text(\"Title\"); text(\"Description\") }",
            0,
        ),
        (
            "col(h: 360dp, role: .button) { row { text(\"Section\") }; text(\"Description\") }",
            0,
        ),
        (
            "scroll_view(h: 80dp) { col(h: .fit) { text(\"Contents\") } }",
            0,
        ),
        ("button(h: 80dp) { text(\"Long label\", max_lines: 2) }", 0),
        ("row(h: 32dp) { spacer(24dp) }", 0),
    ] {
        assert_lint_count(
            &format!(
                "action save()\nskin Pill {{ h: 24dp; bg: #333; radius: 12dp }}\nskin Centered {{ h: 32dp; align_y: .center }}\nexport component App() {{ {body} }}"
            ),
            "unaligned_sized_container",
            count,
        );
    }
}

#[test]
fn change_lint_distinguishes_input_slots_from_payloads_and_unrelated_arguments() {
    for (handler, count) in [
        ("on change => emit self::changed(value)", 1),
        ("on change(next) => emit self::changed(value)", 1),
        (
            "on change(value: next) => { if next != value { emit self::changed(value) } }",
            1,
        ),
        ("on change(next) => set draft = value", 1),
        ("on change(next) => emit write_intent(accepted, value)", 1),
        ("on change(next) => emit self::changed(next)", 0),
        ("on change(value) => emit self::changed(value)", 0),
        ("on change(next) => set draft = next", 0),
        ("on change => emit self::changed(label)", 0),
        ("on change(next) => emit self::history(value, next)", 0),
        (
            "on change(next) => emit self::snapshot({ current: value })",
            1,
        ),
        (
            "on change(next) => emit self::snapshot({ current: next })",
            0,
        ),
        ("on submit => emit self::changed(value)", 0),
    ] {
        assert_lint_count(
            &format!(
                r#"
struct Snapshot {{ current: String }}
export component App(value: String, label: String, inout accepted: String = "") {{
    state draft: String = ""
    event changed(String)
    event history(previous: String, next: String)
    event snapshot(Snapshot)
    text_input(value: value) {{ {handler} }}
}}
"#
            ),
            "stale_change_prop_emit",
            count,
        );
    }
    for event in ["change", "input", "select", "complete", "submit"] {
        for (payload, binder, forwarded, count) in [
            ("(String)", "(next)", "old_prop", 1),
            ("(value: String)", "", "old_prop", 1),
            ("(String)", "(next)", "next", 0),
            ("()", "", "old_prop", 0),
        ] {
            assert_lint_count(
                &format!(
                    r#"
component Editor(value: String) {{ event {event}{payload}; text(value) }}
export component App(old_prop: String) {{
    event changed(String)
    Editor(value: old_prop) {{ on {event}{binder} => emit self::changed({forwarded}) }}
}}
"#
                ),
                "stale_change_prop_emit",
                count,
            );
        }
    }
}

#[test]
fn change_lint_honors_history_fields_inside_record_payloads() {
    for (event, operation, count) in [
        (
            "changed(Change)",
            "emit self::changed({ previous: value, current: next })",
            0,
        ),
        (
            "changed(Change)",
            "emit self::changed({ previous: next, current: value })",
            1,
        ),
        (
            "changed(payload: Envelope)",
            "emit self::changed(payload: { item: { previous: value, current: next } })",
            0,
        ),
        (
            "changed(payload: Envelope)",
            "emit self::changed(payload: { item: { previous: value, current: value } })",
            1,
        ),
        (
            "changed(Envelope)",
            "set draft = { previous: value, current: next }",
            1,
        ),
    ] {
        assert_lint_count(
            &format!(
                r#"
struct Change {{ previous: String; current: String }}
struct Envelope {{ item: Change }}
export component App(value: String) {{
    event {event}
    state draft: Change = {{ previous: "", current: "" }}
    text_input(value: value) {{ on change(next) => {operation} }}
}}
"#
            ),
            "stale_change_prop_emit",
            count,
        );
    }
}

#[test]
fn change_lint_tracks_the_edited_field_through_forwarded_value_branches() {
    for (actual, output, count) in [
        ("form.name", "value", 0),
        ("form.name", "form.title", 0),
        ("draft", "value", 0),
        ("draft", "draft", 1),
        ("form.name", "form.name", 1),
        ("form.name", "source ? fresh : form.name", 1),
        ("form.name", "if_empty ?? form.name", 1),
        ("form.name", "source ? fresh : form.title", 0),
        ("form.name", "if_empty ?? form.title", 0),
    ] {
        assert_lint_count(
            &format!(
                r#"
struct Form {{ name: String; title: String }}
component Editor(value: String) {{ event change(value: String, source: Bool); text(value) }}
export component App(form: Form, draft: String, value: String, if_empty: String?) {{
    event changed(value: String, source: Bool)
    Editor(value: {actual}) {{
        on change(value: fresh, source: source) => emit self::changed(value: {output}, source: source)
    }}
}}
"#
            ),
            "stale_change_prop_emit",
            count,
        );
    }
}

#[test]
fn control_pseudo_lint_uses_the_projection_of_the_actual_part() {
    let rule = "unprojected_control_pseudo";
    for state in [
        "checked",
        "selected",
        "dragging",
        "drop_target",
        "indeterminate",
        "open",
        "invalid",
        "active",
    ] {
        assert_lint_count(
            &format!(
                "skin StateCue {{ when .{state} {{ bg: #fff }} }}\nexport component App() {{ button(skin: StateCue) }}"
            ),
            rule,
            1,
        );
    }
    for (body, count) in [
        (r#"checkbox(value: true, skin: Checked)"#, 0),
        (r#"button(selected: true, skin: Selected)"#, 0),
        (r#"button(skin: Conditional)"#, 0),
        (r#"button(skin: [Conditional, Checked])"#, 1),
        (r#"button(skin: Fallback)"#, 0),
        (r#"button(skin: DisabledRule)"#, 0),
        (r#"row { text("Label", skin: Checked) }"#, 1),
        (r#"row(aria_expanded: true) { when .open { bg: #fff } }"#, 0),
        (
            r#"row &target { text("Label", skin: Checked) @visual_from(&target, .checked) }"#,
            1,
        ),
        (
            r#"row { button &target; text("Label", skin: Checked) @visual_from(&target, .checked) }"#,
            1,
        ),
        (
            r#"row { row &target(aria_expanded: true); text("Label") @visual_from(&target, .open) { when .open { color: #fff } } }"#,
            0,
        ),
        (
            r#"row { text("Label", focusable: true, hit: .none, skin: Pointer) }"#,
            0,
        ),
        (
            r#"row { text("Label", selectable: true, skin: Pointer) }"#,
            0,
        ),
        (r#"row { text("Label", skin: Pointer) }"#, 1),
        (r#"row { text("Label", hit: .opaque, skin: FocusOnly) }"#, 1),
        (
            r#"row { text("Label", focus_mode: .all, skin: FocusOnly) }"#,
            0,
        ),
        (
            r#"row { text("Label", focus_mode: .none, hit: .opaque, skin: FocusOnly) }"#,
            1,
        ),
        (r#"button { text("Label", hit: .none, skin: Pointer) }"#, 1),
        (
            r#"button &target { text("Label", hit: .none, skin: Pointer) @visual_from(&target, .hover, .pressed, .focus_visible) }"#,
            0,
        ),
        (
            r#"button { text("Label", hit: .none) { when .focus_visible { color: #fff } } }"#,
            1,
        ),
        (r#"Plain(skin: Checked)"#, 0),
        (
            r#"checkbox(value: true) { box as part trigger; box(skin: Checked) as part indicator }"#,
            1,
        ),
        (
            r#"checkbox(value: true) { box &target(skin: Checked) as part trigger; box(skin: Checked) as part indicator @visual_from(&target, .checked) }"#,
            0,
        ),
    ] {
        assert_lint_count(
            &format!(
                r#"
skin Checked {{ when .checked {{ opacity: 0.5 }} }}
skin Selected {{ when .selected {{ opacity: 0.5 }} }}
skin Conditional {{ when .hover && !.checked {{ opacity: 0.5 }} }}
skin Fallback {{ when .hover || .checked {{ opacity: 0.5 }} }}
skin DisabledRule {{ when false {{ when .checked {{ opacity: 0.5 }} }} }}
skin Pointer {{ when .hover || .pressed || .focus_visible {{ color: #fff }} }}
skin FocusOnly {{ when .focus_visible {{ color: #fff }} }}
component Plain(...root: Props<Paint>) {{ row(...root) }}
export component App() {{ {body} }}
"#
            ),
            rule,
            count,
        );
    }
    assert_lint_count(
        r#"
skin Checked { when .checked { bg: #fff } }
export component App() wraps headless::Checkbox {
    row(value: true) {
        frame(skin: Checked) as part trigger
        box(skin: Checked) as part indicator
    }
}
"#,
        rule,
        1,
    );
    assert_lint_count(
        r#"
skin Scrubbing { when .dragging { bg: #fff } }
component Editor(...root: Props<Paint>) { text_input(skin: Scrubbing, ...root) }
export component App(value: Number?) wraps headless::DragNumber {
    row(value: value) { Editor() as part input }
}
"#,
        rule,
        0,
    );
}

#[test]
fn control_pseudo_lint_matches_native_controller_parts() {
    for (source, dead) in [
        (
            r#"
skin Mixed { when .indeterminate { bg: #fff } }
export component App(value: Number?) wraps headless::DragNumber {
    row(value: value, skin: Mixed) {
        text_input(skin: Mixed) as part input
        box(skin: Mixed) as part handle
        button(skin: Mixed) as part decrease
        button(skin: Mixed) as part increase
        box(skin: Mixed, key: "dead_mixed")
    }
}
"#,
            &["dead_mixed"][..],
        ),
        (
            r#"
skin Invalid { when .invalid { bg: #fff } }
export component App() wraps headless::Field {
    col(skin: Invalid) {
        text_input(skin: Invalid) as part input
        box(skin: Invalid) as part error
        text("dead_field_label", skin: Invalid) as part label
    }
}
"#,
            &["dead_field_label"][..],
        ),
        (
            r#"
skin Active { when .active { bg: #fff } }
export component App(inout! page: Int) wraps headless::Carousel {
    col(page <=> page) {
        box(skin: Active) as part slide
        button(skin: Active) as part dot
        button(skin: Active) as part previous
        button(skin: Active) as part next
    }
}
"#,
            &["part previous", "part next"][..],
        ),
        (
            r#"
skin Invalid { when .invalid { bg: #fff } }
export component App(inout open: Bool = false) wraps headless::AlertDialog {
    col &host(open <=>? open, skin: Invalid) @portal_host(space: .local, clip: .surface, modal: .surface) {
        button(skin: Invalid) as part trigger
        col(skin: Invalid) as part content @portal(to: &host) {
            button(skin: Invalid) as part safe_action
            button(skin: Invalid) as part close
            box(skin: Invalid, key: "dead_dialog_decoration")
        }
    }
}
"#,
            &["dead_dialog_decoration"][..],
        ),
    ] {
        let rule = "unprojected_control_pseudo";
        let output = check(source, "");
        assert_output_lint_count(source, &output, rule, dead.len());
        let module = format!("@fret(1)\n{source}");
        let spans = output
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == rule)
            .filter_map(|diagnostic| diagnostic.span)
            .filter_map(|(start, end)| module.get(start as usize..end as usize))
            .collect::<Vec<_>>();
        for site in dead {
            assert!(
                spans.iter().any(|span| span.contains(site)),
                "{site}: {spans:?}"
            );
        }
    }
}

#[test]
fn skin_lints_use_reachable_selectors_and_discrete_spread_arguments() {
    for (skin, count) in [
        ("[Base, enabled ? Guarded : null]", 1),
        ("[Base, enabled ? Guarded(armed: false) : null]", 0),
        ("match enabled { true => Guarded, false => Base }", 1),
        ("match false { true => Guarded, false => Base }", 0),
        ("(enabled ? Base : null) ?? Guarded", 1),
        ("(false ? Guarded : null) ?? Base", 0),
        ("(true ? Base : null) ?? Guarded", 0),
        ("Layer", 0),
        ("Layer(mode: .On)", 1),
    ] {
        assert_lint_count(
            &format!(
                r#"
enum Mode {{ Off, On }}
skin Base {{ opacity: 1.0 }}
skin Guarded(armed: Bool = true) {{ when armed && .checked {{ color: #fff }} }}
skin ModeSkin(mode: Mode) {{ when mode == .On && .checked {{ color: #fff }} }}
skin Layer(mode: Mode = .Off) {{ ...ModeSkin(mode: mode) }}
export component App(enabled: Bool) {{ row(skin: {skin}) }}
"#
            ),
            "unprojected_control_pseudo",
            count,
        );
    }
    assert_lint_count(
        r#"
skin Sized(tall: Bool = false) { when tall { h: 24dp } }
skin Layer(tall: Bool = true) { ...Sized(tall: tall) }
export component App(enabled: Bool) {
    col {
        text("Otherwise intrinsic", skin: [Sized, enabled ? Layer : null])
        text("Always intrinsic", skin: Layer(tall: false))
    }
}
"#,
        "fixed_height_text_leaf",
        1,
    );
}

#[test]
fn disabled_ink_lint_checks_ancestral_and_local_skin_rules() {
    for (parent, child, count) in [
        ("skin: Dim", r#"text("Save", color: #fff)"#, 1),
        ("skin: Dim", r#"frame { text("Save", skin: Ink) }"#, 1),
        ("skin: Dim", r#"text("Save")"#, 0),
        (
            "skin: Dim",
            r#"text("Save", color: #fff) { when .disabled { color: #666 } }"#,
            0,
        ),
        (
            "skin: Dim",
            r#"text("Save", skin: OwnDim) @visual_from(&control, .disabled)"#,
            0,
        ),
        ("skin: Dim", r#"text("Save", color: #666)"#, 0),
        ("skin: SameInk", r#"text("Save", color: #111)"#, 0),
        ("skin: UnreachableInk", r#"text("Save", color: #fff)"#, 0),
        (
            "skin: Dim",
            r#"text("Save", color: #fff) { when .disabled { cursor: .default } }"#,
            1,
        ),
        (
            "skin: Dim",
            r#"text("Save", color: disabled ? #fff : #fff)"#,
            1,
        ),
        (
            "skin: Dim",
            r#"text("Save", color: disabled ? #666 : #fff)"#,
            0,
        ),
        ("skin: Opacity", r#"text("Save", color: #fff)"#, 0),
        ("color: #666", r#"text("Save", color: #fff)"#, 0),
        (
            "skin: Dim",
            r#"frame(color: #bbb) { text("Save", color: #fff) }"#,
            0,
        ),
    ] {
        assert_lint_count(
            &format!(
                r#"
skin Dim {{ when .disabled {{ color: #666 }} }}
skin SameInk {{ color: #fff; when .disabled {{ color: #fff }} }}
skin UnreachableInk(enabled: Bool = false) {{ when enabled && .disabled {{ color: #666 }} }}
skin Opacity {{ when .disabled {{ opacity: 0.5 }} }}
skin Ink {{ color: #fff }}
skin OwnDim {{ ...Ink; ...Dim }}
export component App(disabled: Bool) {{ button &control(disabled: disabled, {parent}) {{ {child} }} }}
"#
            ),
            "dead_disabled_child_color",
            count,
        );
    }
}

#[test]
fn clipped_text_lint_checks_only_fixed_non_scaling_block_sizes() {
    for (properties, content, count) in [
        ("h: 24dp, overflow: .clip", r#"text("Title")"#, 1),
        ("h: 24px, overflow_y: .clip", r#"text("Title")"#, 1),
        (
            "h: clamp(12dp, 24dp, .unbounded), overflow: .clip",
            r#"text("Title")"#,
            1,
        ),
        (
            "h: clamp(24dp, .fit, 24dp), overflow: .clip",
            r#"text("Title")"#,
            1,
        ),
        ("skin: Viewport", r#"text("Title")"#, 1),
        ("h: 24dp, overflow_x: .clip", r#"text("Title")"#, 0),
        (
            "h: 24dp, overflow: .clip, overflow_y: .visible",
            r#"text("Title")"#,
            0,
        ),
        ("h: 1.5rem, overflow: .clip", r#"text("Title")"#, 0),
        (
            "h: $Tokens.font.title * 2, overflow: .clip",
            r#"text("Title")"#,
            0,
        ),
        ("h: .fit, overflow: .clip", r#"text("Title")"#, 0),
        (
            "h: clamp(24dp, .fit, .unbounded), overflow: .clip",
            r#"text("Title")"#,
            0,
        ),
        (
            "h: clamp(24dp, .fit, 88dp), overflow: .clip",
            r#"text("Title")"#,
            0,
        ),
        ("h: 24dp, overflow: .clip", "box", 0),
        ("h: 24dp, overflow: .clip", r#"Caption(label: "Title")"#, 1),
        (
            "h: $Tokens.control.height, overflow: .clip",
            r#"Caption(label: "Title")"#,
            1,
        ),
        (
            "h: $Tokens.control.mixed, overflow: .clip",
            r#"Caption(label: "Title")"#,
            0,
        ),
        ("skin: Viewport, h: .fit", r#"text("Title")"#, 0),
    ] {
        assert_lint_count(
            &format!(
                r#"
tokens Tokens {{
    font {{ title: Length = 1rem }}
    control {{ height: Length = 24dp; mixed: Length = 24dp }}
}}
theme scaled for Tokens {{ control {{ height = 28px; mixed = 1.5rem }} }}
skin Viewport {{ h: 24dp; overflow_y: .clip }}
component Caption(label: String) {{ TextLeaf(label: label) }}
component TextLeaf(label: String) {{ text(label) }}
export component App() {{ row({properties}) {{ {content} }} }}
"#
            ),
            "clipped_fixed_dp_text_container",
            count,
        );
    }
}

#[test]
fn rtl_library_lint_catches_edges_without_i18n_and_inherits_physical_order_islands() {
    let rule = "physical_edge_in_rtl_project";
    for (body, count) in [
        (
            "row(pad_left: 4dp, pad_right: 4dp, margin_left: 4dp, margin_right: 4dp)",
            4,
        ),
        ("box(left: 4dp, right: 4dp)", 2),
        (
            "row(border_left: { width: 1px, color: #fff }, border_right: { width: 1px, color: #fff })",
            2,
        ),
        ("row(radius_top_left: 4dp, radius_bottom_right: 4dp)", 2),
        (
            "stack { box(anchor: .top_left); box(anchor: .bottom_right) }",
            2,
        ),
        ("row(pad: { left: 4dp, right: 4dp })", 1),
        (
            "row(direction: .ltr, pad_left: 4dp) { row { box(margin_right: 4dp) } }",
            0,
        ),
        (
            "row(direction: .ltr) { row(direction: .rtl, pad_left: 4dp) }",
            1,
        ),
        ("row(skin: Island) { row(pad_right: 4dp) }", 0),
        ("row(direction: .ltr) { row(skin: Physical) }", 0),
        ("row { row(skin: Physical) }", 1),
        (
            "row(direction: rtl ? .rtl : .ltr) { row(skin: Physical) }",
            1,
        ),
        (
            "row(direction: rtl ? .ltr : .ltr) { row(skin: Physical) }",
            0,
        ),
        (
            "row(direction: .ltr) { when rtl { direction: .rtl }; row(skin: Physical) }",
            1,
        ),
        (
            "row(direction: .ltr) { row(skin: MaybeRtl) { row(skin: Physical) } }",
            1,
        ),
        ("row { row(skin: Conditional(island: true)) }", 0),
        ("row { row(skin: Conditional(island: false)) }", 1),
    ] {
        let source = format!(
            r#"
skin Island {{ direction: .ltr; pad_left: 4dp }}
skin Physical {{ pad_left: 4dp }}
skin MaybeRtl {{ when .disabled {{ direction: .rtl }} }}
skin Conditional(island: Bool) {{ when island {{ direction: .ltr }}; ...Physical }}
export component App(rtl: Bool) {{ {body} }}
"#
        );
        let output = check_package(&source, "", "library", false);
        // Physical spellings can also be rejected by the single-slot grammar.
        assert_diagnostic_count(&source, &output, rule, count);
    }
    let source = "export component App() { row(pad_left: 4dp) }";
    assert_diagnostic_count(source, &check_package(source, "", "app", false), rule, 0);
    let logical = r#"
component Arbitrary(left: Length, right: Length) { box(w: left + right) }
export component App() {
    row(pad: { start: 4dp }, margin: { end: 4dp }) {
        box(anchor: .bottom_end)
        Arbitrary(left: 4dp, right: 4dp)
    }
}
"#;
    let output = check_package(logical, "", "library", false);
    assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
    let public = "export skin AnyDirection { pad_left: 8dp }\nexport component App() { row(direction: .ltr, skin: AnyDirection) }";
    assert_diagnostic_count(
        public,
        &check_package(public, "", "library", false),
        rule,
        1,
    );
}

#[test]
fn stretch_lint_checks_both_conditional_branches_with_the_same_size_basis_rules() {
    for (body, count) in [
        ("row(w: .fit) { box(w: horizontal ? 1fr : .fill) }", 1),
        (
            "col(w: .fit) { box(w: horizontal ? 80dp : (true ? .fill : .fit)) }",
            1,
        ),
        ("col(h: .fit) { frame(h: horizontal ? 1fr : .auto) }", 1),
        (
            "col(w: .fit) { box(skin: Stretch(horizontal: horizontal)) }",
            1,
        ),
        ("row(w: .fit) { spacer(horizontal ? 1fr : 8dp) }", 1),
        ("row(w: 80dp) { box(w: horizontal ? 1fr : .fill) }", 0),
        (
            "col(w: .fit) { box(w: horizontal ? 1fr : .fill); box(w: 80dp) }",
            0,
        ),
        (
            "col(w: .fit) { box(w: horizontal ? clamp(16dp, 1fr, .unbounded) : .fit) }",
            0,
        ),
        (
            "col(w: .fit) { box(w: clamp(16dp, horizontal ? 1fr : .fill, .unbounded)) }",
            0,
        ),
        ("col(w: .fit) { box(w: horizontal ? 12dp : .fit) }", 0),
        ("col(w: .fit) { box(w: true ? 12dp : .fill) }", 0),
        ("col(w: horizontal ? .fit : 160dp) { box(w: .fill) }", 1),
        ("col(w: horizontal ? 120dp : 160dp) { box(w: .fill) }", 0),
        (
            "col(w: .fit) { box(w: horizontal ? .fill : .auto); box(w: horizontal ? 60dp : 80dp) }",
            0,
        ),
        (
            "col(w: .fit) { box(w: horizontal ? .fill : .auto); box(w: horizontal ? 60dp : .auto) }",
            1,
        ),
    ] {
        assert_lint_count(
            &format!(
                "skin Stretch(horizontal: Bool) {{ w: horizontal ? 1fr : .fit }}\nexport component App(horizontal: Bool) {{ {body} }}"
            ),
            "empty_stretch_in_fit",
            count,
        );
    }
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

#[test]
fn final_paint_winner_must_cover_the_intersection_on_the_same_property() {
    for (rule, first, second) in [
        ("hover_overrides_selection_state", "selected", "hover"),
        ("hover_overrides_selection_state", "hover", "selected"),
        ("pressed_shadowed_by_selection", "pressed", "selected"),
    ] {
        for inline in [true, false] {
            for (last, expected) in [
                ("", true),
                ("bg: #888", false),
                ("border_color: #888", true),
            ] {
                let a = format!("when .{first} {{ bg: #fff }}");
                let b = format!(
                    "when .{second} {{ bg: #000 }} when .{first} && .{second} {{ {last} }}"
                );
                let source = if inline {
                    format!(
                        "skin Base {{ {a} }}\nexport component App() {{ frame(skin: Base) {{ {b} }} }}"
                    )
                } else {
                    format!(
                        "skin Base {{ {a} {b} }}\nexport component App() {{ frame(skin: Base) }}"
                    )
                };
                let output = check(&source, &format!("{rule} = 'warn'"));
                assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
                assert_eq!(
                    lint(&output, rule).is_some(),
                    expected,
                    "{source}: {:?}",
                    output.diagnostics
                );
            }
        }
    }
}

#[test]
fn hover_and_pressed_feedback_report_independent_lint_levels_at_the_same_span() {
    let hover = "hover_overrides_selection_state";
    let pressed = "pressed_shadowed_by_selection";
    let feedback = "when .hover { bg: #fff } when .pressed { bg: #888 }";
    let selection = "when .selected { bg: #000 }";
    for source in [
        format!("export component App() {{ frame {{ {feedback} {selection} }} }}"),
        format!(
            "skin Feedback {{ {feedback} }}\nskin Selection {{ {selection} }}\nexport component App() {{ frame(skin: [Feedback, Selection]) }}"
        ),
    ] {
        let levels = [
            ("allow", None),
            ("warn", Some(Severity::Warning)),
            ("deny", Some(Severity::Error)),
        ];
        for (hover_level, hover_severity) in levels {
            for (pressed_level, pressed_severity) in levels {
                let output = check(
                    &source,
                    &format!("{hover} = '{hover_level}'\n{pressed} = '{pressed_level}'"),
                );
                assert_eq!(
                    output.fretb.is_some(),
                    hover_severity != Some(Severity::Error)
                        && pressed_severity != Some(Severity::Error),
                    "{source}\n{:#?}",
                    output.diagnostics
                );
                let mut spans = Vec::new();
                for (rule, severity) in [(hover, hover_severity), (pressed, pressed_severity)] {
                    let matches: Vec<_> = output
                        .diagnostics
                        .iter()
                        .filter(|diagnostic| diagnostic.code == rule)
                        .collect();
                    assert_eq!(
                        matches.len(),
                        usize::from(severity.is_some()),
                        "{source}\n{:#?}",
                        output.diagnostics
                    );
                    if let Some(diagnostic) = matches.first() {
                        assert_eq!(Some(diagnostic.severity), severity);
                        spans.push(diagnostic.span.expect("paint winner span"));
                    }
                }
                if let [first, second] = spans.as_slice() {
                    assert_eq!(first, second);
                }
            }
        }
    }
}

#[test]
fn unbounded_dialog_and_dead_event_are_reported_at_the_owner() {
    let source = "export component App() { event close()\n frame(role: .dialog, w: 360dp) }";
    let levels = "unbounded_popup_width='warn'\nunemitted_component_event='warn'";
    let output = check(source, levels);
    for rule in ["unbounded_popup_width", "unemitted_component_event"] {
        assert_eq!(
            lint(&output, rule),
            Some(Severity::Warning),
            "{:?}",
            output.diagnostics
        );
    }
    let fixed = check(
        &source.replace(
            "360dp)",
            "clamp(0dp, 360dp, 100vw)) { on click => emit self::close() }",
        ),
        levels,
    );
    assert!(fixed.diagnostics.is_empty(), "{:?}", fixed.diagnostics);
}

#[test]
fn attached_skin_pseudos_share_scope_and_cover_each_border_edge() {
    let rule = "hover_overrides_selection_state";
    let source = r#"
skin First { when .hover { border_color: #000 } }
skin Last {
    when .selected && !.focus_visible { border_color: #fff }
    when .selected && .hover && !.focus_visible { border_color: #888 }
}
export component App() { frame(skin: [First, Last]) }
"#;
    for (edge, expected) in [("border_color", false), ("border_top_color", true)] {
        let output = check(
            &source.replace("border_color: #888", &format!("{edge}: #888")),
            &format!("{rule}='warn'"),
        );
        assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
        assert_eq!(
            lint(&output, rule).is_some(),
            expected,
            "{:?}",
            output.diagnostics
        );
    }
}

#[test]
fn interactive_nodes_retain_their_own_pointer_and_keyboard_feedback() {
    for (tag, count) in [("button", 1), ("text_input", 1), ("frame", 0)] {
        for pseudo in ["hover", "pressed", "focus_visible"] {
            assert_lint_count(
                &format!(
                    "export component App() {{ col {{ button &source; {tag} @visual_from(&source, .{pseudo}) }} }}"
                ),
                "visual_from_shadows_interactive_pseudo",
                count,
            );
        }
    }
}

mod craft;

#[test]
fn int_to_number_precision_loss_checks_the_integer_before_rounding() {
    let rule = "int_to_number_precision_loss";
    let app =
        |ty: &str, value: &str| format!("export component Main(n: {ty} = {value}) {{ frame }}");
    for value in [
        "9007199254740993",
        "-9_007_199_254_740_993",
        "9007199254740993 + 1.0",
        "9007199254740993 / 2",
    ] {
        let output = check(&app("Number", value), "");
        assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
        assert_eq!(lint(&output, rule), Some(Severity::Warning), "{value}");
        assert_eq!(output.diagnostics.len(), 1, "{:?}", output.diagnostics);
    }
    for (ty, value) in [
        ("Number", "9007199254740992"),
        ("Number", "-9007199254740992"),
        ("Int", "9007199254740993"),
        ("Number", "9007199254740993.0"),
    ] {
        let output = check(&app(ty, value), "");
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    }
    let denied = check(
        &app("Number", "9007199254740993"),
        "int_to_number_precision_loss = 'deny'",
    );
    assert_eq!(lint(&denied, rule), Some(Severity::Error));
}

#[test]
fn precision_traces_static_origins_and_respects_deny() {
    let rule = "int_to_number_precision_loss";
    for statement in [
        "let big = 9007199254740993; let x: Number = big",
        "let x = (flag ? 9007199254740993 : 0) * 1.0",
        "let x = (match flag { true => 9007199254740993, false => 0 }) * 1.0",
        "let x: Number = flag ? -9007199254740993 : -1",
        "let x: Number = match flag { true => -9007199254740993, false => -1 }",
        "let big: Secret<Int> = 9007199254740993; let x: Secret<Number> = big",
        "let x = oklch(0.5, 0.1, 9007199254740993)",
        "let x: Number = 18446744073709551617",
    ] {
        let source = format!("export component Main(flag: Bool) {{ {statement}; frame }}");
        for (config, severity) in [
            ("", Severity::Warning),
            ("int_to_number_precision_loss = 'deny'", Severity::Error),
        ] {
            let output = check(&source, config);
            assert_eq!(
                lint(&output, rule),
                Some(severity),
                "{statement}: {:?}",
                output.diagnostics
            );
            assert_eq!(
                output.fretb.is_some(),
                severity == Severity::Warning,
                "{statement}: {:?}",
                output.diagnostics
            );
        }
    }
    for expression in [
        "(false ? 9007199254740993 : 0) * 1.0",
        "oklch(0.5, 0.1, 9007199254740993deg)",
        "9007199254740993.0",
    ] {
        let output = check(
            &format!("export component Main() {{ let x = {expression}; frame }}"),
            "",
        );
        assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
        assert_eq!(lint(&output, rule), None);
    }
}

#[test]
fn precision_pattern_span_includes_the_original_sign() {
    for token in ["9007199254740993", "-9007199254740993"] {
        let source = format!(
            "export component Main(x: Number) {{\n    let n = match x {{\n        {token} => 1, _ => 0 }}\n    frame\n}}"
        );
        let output = check(&source, "");
        let start = ("@fret(1)\n".len() + source.find(token).unwrap()) as u32;
        let diagnostic = output
            .diagnostics
            .iter()
            .find(|d| d.code == "int_to_number_precision_loss")
            .unwrap();
        assert_eq!(diagnostic.span, Some((start, start + token.len() as u32)));
    }
}

#[test]
fn precision_deduplicates_helper_bodies_but_keeps_distinct_arguments() {
    let source = "fn big() -> Number = 9007199254740993\nfn pass(n: Number) -> Number = n\nexport component Main() { let a = big(); let b = big(); let c = pass(9007199254740993); let d = pass(9007199254740993); frame }";
    let output = check(source, "");
    let mut spans: Vec<_> = output
        .diagnostics
        .iter()
        .filter(|d| d.code == "int_to_number_precision_loss")
        .map(|d| d.span.unwrap())
        .collect();
    spans.sort();
    let expected: Vec<_> = format!("@fret(1)\n{source}")
        .match_indices("9007199254740993")
        .map(|(i, text)| (i as u32, (i + text.len()) as u32))
        .collect();
    assert_eq!(spans, expected, "{:?}", output.diagnostics);
}

#[test]
fn integer_clamp_order_is_exact_above_two_to_the_53rd() {
    let output = check(
        "export component Main() { let x = clamp(9007199254740993, 0, 9007199254740992); frame }",
        "",
    );
    assert_eq!(lint(&output, "E215"), Some(Severity::Error));
}

#[test]
fn relation_strings_are_checked_once_even_in_unused_generic_bodies() {
    for expr in [r#""bad""#, r#"f"{label}""#, r#"label == "" ? null : "bad""#] {
        let output = check(
            &format!(
                r#"component Unused<T>(value: T, label: String) {{ row(labelled_by: {expr}) }}
export component App() {{ row(described_by: "bad") }}
"#
            ),
            "",
        );
        assert_eq!(
            output
                .diagnostics
                .iter()
                .filter(|d| d.code == "invalid_a11y_relation_ref")
                .count(),
            2,
            "{:?}",
            output.diagnostics
        );
    }
}

fn assert_lint_levels(rule: &str, source: &str, default: Option<Severity>) {
    for (level, expected) in [
        ("", default),
        ("allow", None),
        ("warn", Some(Severity::Warning)),
        ("deny", Some(Severity::Error)),
    ] {
        let config = if level.is_empty() {
            String::new()
        } else {
            format!("{rule} = '{level}'")
        };
        let output = check(source, &config);
        assert_eq!(
            lint(&output, rule),
            expected,
            "{rule} {level}: {:#?}",
            output.diagnostics
        );
        assert_eq!(
            output.fretb.is_some(),
            expected != Some(Severity::Error),
            "{rule} {level}: {:#?}",
            output.diagnostics
        );
    }
}

#[test]
fn narrow_single_line_text_checks_height_and_resolved_leaf_styles() {
    let rule = "narrow_single_line_text";
    assert_lint_levels(
        rule,
        "export component App(title: String) { row(h: 40dp) { text(title) } }",
        Some(Severity::Warning),
    );
    expect_warnings(
        r#"
        skin Single { max_lines: 1 }
        skin Short { truncate: true }
        export component App(title: String) {
            col {
                row(h: clamp(10dp, .fit, 36dp)) { text(f"{title}") }
                row(h: 41dp) { text(title) }
                row(h: 32dp) {
                    text("static")
                    text(title, skin: Single)
                    text(title, skin: Short)
                    text(title, truncate: true)
                    text(title, max_lines: 1, overflow_wrap: .anywhere)
                }
            }
        }"#,
        rule,
        1,
    );
}

#[test]
fn overlay_in_pane_surface_respects_portals_and_overlay_roots() {
    let rule = "overlay_in_pane_surface";
    expect_warnings(
        "component Modal() { stack {} } export component Panel() { stack { Modal() } }",
        rule,
        1,
    );
    assert_lint_levels(
        rule,
        "export component DockPane(open: Bool) { col { dialog(open: open) } }",
        Some(Severity::Warning),
    );
    expect_warnings(
        r#"export component Pane(open: Bool) {
        stack &host @portal_host(space: .surface, clip: .surface, modal: .surface) {
            row { dialog(open: open) }
            box(open: open) @portal(to: &host) { dialog(open: open) }
        }
    }"#,
        rule,
        0,
    );
    expect_warnings(
        "export component App(open: Bool) { dialog(open: open) }",
        rule,
        0,
    );
    expect_warnings(
        r#"export component DockPane() {
        event dismiss()
        stack { frame(w: .fill, h: .fill, bg: #0000) { on press => emit self::dismiss() } }
    }"#,
        rule,
        1,
    );
}

#[test]
fn for_missing_stable_key_checks_the_index_binder_and_format_holes() {
    let rule = "for_missing_stable_key";
    assert_lint_levels(
        rule,
        "export component App(items: List<String>) { for item, idx in items key idx { frame } }",
        Some(Severity::Warning),
    );
    expect_warnings(
        r#"export component App(items: List<String>) { for item, idx in items key f"{idx}" { frame } }"#,
        rule,
        1,
    );
    expect_warnings(
        "export component App(items: List<String>) { for item, idx in items key item { frame } }",
        rule,
        0,
    );
    assert!(
        !fret_syntax::parse(
            "@fret(1)\nexport component App(items: List<String>) { for item in items { frame } }"
        )
        .is_ok()
    );
}

#[test]
fn unbounded_scroll_for_loop_checks_direct_inputs_and_virtual_identity() {
    let rule = "unbounded_scroll_for_loop";
    let library = check_package(
        "export component ListPanel(items: List<String>) { scroll_view(h: 80dp) { for item in items key item { frame } } }",
        "",
        "library",
        false,
    );
    assert_eq!(lint(&library, rule), Some(Severity::Warning));
    assert_lint_levels(
        rule,
        "export component App(items: List<String>) { scroll_view(h: 80dp) { for item in items key item { frame } } }",
        Some(Severity::Warning),
    );
    expect_warnings(
        r#"extern readonly items: List<String> = "items"
        export component App() { scroll_view(h: 80dp) { col { for item in items key item { frame } } } }"#,
        rule,
        1,
    );
    for source in [
        "export component App(items: VirtualAdapter<String>) { scroll_view(h: 80dp) { for item in @virtual(items, extent: 24dp) { frame } } }",
        "export component App() { scroll_view(h: 80dp) { for item in [1, 2, 3] key item { frame } } }",
        "export component App(items: List<String>) { for item in items key item { frame } }",
    ] {
        expect_warnings(source, rule, 0);
        expect_warnings(source, "for_missing_stable_key", 0);
    }
}

#[test]
fn design_token_rules_are_opt_in_for_nodes_and_skins() {
    for (rule, property) in [
        ("no_raw_color", "color: #ff0"),
        ("no_raw_font_size", "font_size: 14dp"),
        ("no_raw_radius", "radius: 4dp"),
    ] {
        for source in [
            format!("export component App() {{ row({property}) }}"),
            format!("skin Raw {{ {property} }} export component App() {{ row(skin: Raw) }}"),
        ] {
            assert_lint_levels(rule, &source, None);
        }
    }
    let config = "no_raw_color = 'warn'\nno_raw_radius = 'warn'\nno_raw_font_size = 'warn'";
    let clean = check(
        r#"
        tokens Palette as palette { paint: Color = #fff; curve: Length = 4dp; size: Length = 12dp }
        theme other for Palette { paint = #000; curve = 3dp; size = 16dp }
        skin Clean { radius: $palette.curve; font_size: $palette.size; color: $palette.paint }
        export component App() {
            col(skin: Clean) {
                row(bg: #0000, radius: 0)
                row(bg: #ffffff00, radius: 0dp)
                row(bg: srgba(1.0, 0.0, 0.0, 0.0), radius: 0px)
            }
        }"#,
        config,
    );
    assert!(clean.fretb.is_some(), "{:#?}", clean.diagnostics);
    for rule in ["no_raw_color", "no_raw_radius", "no_raw_font_size"] {
        assert_eq!(lint(&clean, rule), None);
    }
    for paint in [
        "#000",
        "#ff0000",
        "#ffffff10",
        "srgba(1.0, 0.0, 0.0, 1.0)",
        "oklch(0.5, 0.1, 20deg)",
    ] {
        let output = check(
            &format!("export component App() {{ frame(bg: {paint}) }}"),
            config,
        );
        assert!(output.fretb.is_some(), "{paint} {:#?}", output.diagnostics);
        assert_eq!(
            lint(&output, "no_raw_color"),
            Some(Severity::Warning),
            "{paint}"
        );
    }
}

#[test]
fn icon_only_control_checks_concrete_calls_and_forwarded_labels() {
    let rule = "icon_only_control_missing_a11y_label";
    expect_warnings("export component App() { toggle { frame } }", rule, 1);
    assert_lint_levels(
        rule,
        r#"export component App() { button { icon(path: "M0 0H1", view_box: (0.0, 0.0, 1.0, 1.0)) } }"#,
        Some(Severity::Warning),
    );
    expect_warnings("export component App() { button {} }", rule, 1);
    expect_warnings(
        r#"component IconButton(...root: Props<A11y>) { button(...root) { frame } }
        export component App() { col { IconButton() ; IconButton(a11y_label: "Close") } }"#,
        rule,
        1,
    );
    for source in [
        r#"export component App() { button(a11y_label: "Close") { frame } }"#,
        r#"export component App() { button { text("Close") } }"#,
        r#"export component App() { button { slot content } }"#,
        r#"component IconButton(label: String, ...root: Props<A11y>) { button(...root, a11y_label: label) { frame } } export component App() { IconButton(label: "Close") }"#,
    ] {
        expect_warnings(source, rule, 0);
    }
}

#[test]
fn loop_keys_traces_extern_fields_let_aliases_and_ternary_index_keys() {
    // A-P2-9: Expr::Field on extern struct and local `let` aliases trigger unbounded_scroll_for_loop.
    let field_and_let = r#"
    struct Model { items: List<String> }
    extern readonly model: Model = "host.model"
    export component App(direct: List<String>, view: Model) {
        let rows = model.items
        let direct_alias = direct
        scroll_view(h: 80dp) {
            col {
                for item in model.items key item { frame }
                for item in rows key item { frame }
                for item in direct_alias key item { frame }
                for item in view.items key item { frame }
            }
        }
    }"#;
    expect_warnings(field_and_let, "unbounded_scroll_for_loop", 3);

    // Bounded local literal alias must not trigger.
    expect_warnings(
        r#"export component App() {
            let fixed = ["a", "b"]
            scroll_view(h: 80dp) { for item in fixed key item { frame } }
        }"#,
        "unbounded_scroll_for_loop",
        0,
    );

    // A-P2-10: Ternary where ALL branches depend on loop index still triggers for_missing_stable_key.
    expect_warnings(
        r#"export component App(flag: Bool, items: List<String>) {
            for item, idx in items key (flag ? idx : idx + 1) { frame }
        }"#,
        "for_missing_stable_key",
        1,
    );
    // Stable ID with index fallback (log_console pattern) remains allowed.
    expect_warnings(
        r#"struct Row { id: u64 }
        export component App(rows: List<Row>) {
            for row, idx in rows key (row.id == 0u64 ? f"index-{idx}" : f"id-{row.id}") { frame }
        }"#,
        "for_missing_stable_key",
        0,
    );
}

#[test]
fn design_tokens_handles_signed_colors_shadowed_fns_business_params_and_defaults() {
    let config = "no_raw_color = 'warn'\nno_raw_radius = 'warn'\nno_raw_font_size = 'warn'";

    // A-P2-11: signed and grouped channel literals in oklch().
    for paint in [
        "oklch(0.5, 0.1, -20deg)",
        "oklch((0.5), (0.1), (-20deg))",
        "linear_rgba(0.2, 0.4, 0.6, 1.0)",
    ] {
        let output = check(
            &format!("export component App() {{ frame(bg: {paint}) }}"),
            config,
        );
        assert!(output.fretb.is_some(), "{paint} {:#?}", output.diagnostics);
        assert_eq!(
            lint(&output, "no_raw_color"),
            Some(Severity::Warning),
            "{paint}"
        );
    }

    // A-P2-12: local helper function named `rgba` or shadowing `oklch` is not a raw color constructor.
    let shadowed_fn = check(
        r#"tokens Palette as palette { ink: Color = #fff }
        fn rgba(r: Number, g: Number, b: Number, a: Number) -> Color { $palette.ink }
        fn oklch(l: Number, c: Number, h: Angle) -> Color { $palette.ink }
        export component App() {
            col {
                frame(bg: rgba(1.0, 0.0, 0.0, 1.0))
                frame(bg: oklch(0.5, 0.1, 20deg))
            }
        }"#,
        config,
    );
    assert!(
        shadowed_fn.fretb.is_some(),
        "{:#?}",
        shadowed_fn.diagnostics
    );
    assert_eq!(lint(&shadowed_fn, "no_raw_color"), None);

    // A-P2-13: business component parameters named `radius` or `font_size` are not raw style properties.
    let business_params = check(
        r#"component Gauge(radius: Length, font_size: Length) {
            frame(w: radius, h: font_size)
        }
        component Forwarded(...root: Props<Paint, Layout, Typography>) {
            col(...root) { text("hi") }
        }
        export component App() {
            col {
                Gauge(radius: 12dp, font_size: 14dp)
                Forwarded(radius: 8dp, font_size: 16dp)
            }
        }"#,
        config,
    );
    assert!(
        business_params.fretb.is_some(),
        "{:#?}",
        business_params.diagnostics
    );
    assert_eq!(
        business_params
            .diagnostics
            .iter()
            .filter(|d| d.code == "no_raw_radius")
            .count(),
        1,
        "{:#?}",
        business_params.diagnostics
    );
    assert_eq!(
        business_params
            .diagnostics
            .iter()
            .filter(|d| d.code == "no_raw_font_size")
            .count(),
        1,
        "{:#?}",
        business_params.diagnostics
    );

    // A-P2-14: component and skin parameter defaults flowing into style properties are checked
    // (while `tokens` and `theme` declarations remain exempt).
    let defaults = check(
        r#"tokens Palette as p { ink: Color = #112233; rad: Length = 8dp; body: Length = 14dp }
        theme dark for Palette { ink = #445566; rad = 10dp; body = 16dp }
        component Badge(
            tint: Color = #ff0000,
            corner: Length = 8dp,
            text_sz: Length = 14dp,
            ignored_len: Length = 24dp,
        ) {
            let corner_alias = corner
            col(bg: tint, radius: corner_alias) {
                text("hi", font_size: text_sz)
                frame(w: ignored_len)
            }
        }
        export component App() {
            col { Badge() }
        }"#,
        config,
    );
    assert!(defaults.fretb.is_some(), "{:#?}", defaults.diagnostics);
    for rule in ["no_raw_color", "no_raw_radius", "no_raw_font_size"] {
        assert_eq!(
            defaults
                .diagnostics
                .iter()
                .filter(|d| d.code == rule)
                .count(),
            1,
            "{rule}: {:#?}",
            defaults.diagnostics
        );
    }

    // Skin parameter defaults that flow into paint/radius/typography properties are also checked.
    let skin_defaults = check(
        r#"skin Pill(
            surface_bg: Color = oklch(0.5, 0.1, -15deg),
            r: Length = 6dp,
            fs: Length = 13dp,
        ) {
            bg: surface_bg
            radius: r
            font_size: fs
        }
        export component App() {
            col(skin: Pill())
        }"#,
        config,
    );
    for rule in ["no_raw_color", "no_raw_radius", "no_raw_font_size"] {
        assert_eq!(
            skin_defaults
                .diagnostics
                .iter()
                .filter(|d| d.code == rule)
                .count(),
            1,
            "{rule}: {:#?}",
            skin_defaults.diagnostics
        );
    }
}

#[test]
fn surfaces_and_narrow_bar_handle_multi_hop_wrappers_tokens_size_shorthand_and_renamed_imports() {
    // A-P2-15 & A-P2-16: multi-hop wrapper chains and rejecting empty/hidden/decorative text labels.
    expect_warnings(
        r#"component BaseBtn(...root: Props<A11y>) { button(...root) { frame } }
        component ToolbarBtn(...root: Props<A11y>) { BaseBtn(...root) }
        component EmptyTextBtn(...root: Props<A11y>) { button(...root) { text("") } }
        component HiddenTextBtn(...root: Props<A11y>) { button(...root) { text("Close", visible: false) } }
        component DecorTextBtn(...root: Props<A11y>) { button(...root) { text("Close", a11y: .decorative) } }
        export component App() {
            col {
                ToolbarBtn()
                ToolbarBtn(a11y_label: "Save")
                EmptyTextBtn()
                HiddenTextBtn()
                DecorTextBtn()
            }
        }"#,
        "icon_only_control_missing_a11y_label",
        4,
    );

    // A-P2-17: LengthTokens ($m.bar) and size: shorthand in narrow_single_line_text.
    expect_warnings(
        r#"tokens Metrics as m { bar: Length = 32dp; tall: Length = 64dp }
        export component App(title: String) {
            col {
                row(h: $m.bar) { text(title) }
                row(size: $m.bar) { text(title) }
                row(size: 32dp, h: $m.tall) { text(title) }
            }
        }"#,
        "narrow_single_line_text",
        2,
    );

    // A-P2-18: size: .fill in full-bleed dismiss backdrop detection.
    expect_warnings(
        r#"export component DockPane() {
            event dismiss()
            stack {
                frame(size: .fill, bg: #0000) {
                    on press => emit self::dismiss()
                }
            }
        }"#,
        "overlay_in_pane_surface",
        1,
    );

    // A-P2-19: renamed import `import { Modal as Popup }` resolved via target definition/controller.
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "app/fret.toml",
        "[package]\nname = 'renamed_overlay'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    fs.insert_text(
        "app/src/modal.fret",
        "@fret(1)\nexport component Modal() { stack {} }\n",
    );
    fs.insert_text(
        "app/src/main.fret",
        "@fret(1)\nimport { Modal as Popup } from \"./modal.fret\"\nexport component Panel() { stack { Popup() } }\n",
    );
    let output = compile_package(&fs, "app", None, &CompileOptions::default());
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    assert_eq!(
        output
            .diagnostics
            .iter()
            .filter(|d| d.code == "overlay_in_pane_surface")
            .count(),
        1,
        "{:#?}",
        output.diagnostics
    );
}
