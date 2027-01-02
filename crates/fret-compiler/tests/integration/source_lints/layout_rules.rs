use super::*;

#[test]
fn portal_only_wrappers_require_contents_only_for_empty_flow_boxes() {
    let rule = "portal_only_wrapper_needs_display_contents";
    let source = |wrapper: &str| {
        format!(
            r#"skin Panel {{ bg: #fff }}
export component App(show: Bool) {{
    row &host @portal_host(space: .surface, clip: .surface, modal: .none) {{
        {wrapper}
    }}
}}"#
        )
    };
    for tag in ["row", "col", "box", "frame", "stack"] {
        let bad = source(&format!("{tag} {{ frame @portal(to: &host) }}"));
        expect_warnings(&bad, rule, 1);
    }
    let multiple =
        source("col(display: .auto) { frame @portal(to: &host); row @portal(to: &host) }");
    expect_warnings(&multiple, rule, 1);
    assert_eq!(
        lint(&check(&multiple, &format!("{rule} = 'allow'")), rule),
        None
    );
    assert_eq!(
        lint(&check(&multiple, &format!("{rule} = 'deny'")), rule),
        Some(Severity::Error)
    );
    for clean in [
        "col(display: .contents) { frame @portal(to: &host) }",
        "row(display: show ? .auto : .contents) { frame @portal(to: &host) }",
        "row(display: .none) { frame @portal(to: &host) }",
        "stack { frame @portal(to: &host); text(\"Trigger\") }",
        "col { slot trigger; frame @portal(to: &host) }",
        "col { if show { frame }; frame @portal(to: &host) }",
        "row(w: 24dp) { frame @portal(to: &host) }",
        "col(size: 32dp) { frame @portal(to: &host) }",
        "col(bg: #fff) { frame @portal(to: &host) }",
        "col(skin: Panel) { frame @portal(to: &host) }",
        "row(border: { width: 1dp, color: #fff }) { frame @portal(to: &host) }",
        "row(outline: { width: 1dp, color: #fff }) { frame @portal(to: &host) }",
        "frame @portal(to: &host)",
        "col {}",
    ] {
        assert_lint_count(&source(clean), rule, 0);
    }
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
        r#"slider { text("Start") @wire(headless::Slider::Track); text("End"); row @wire(headless::Slider::Thumb) }"#,
        r#"switch { text("Label") @wire(headless::Switch::Trigger); row }"#,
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
        r#"slider { text("Start", offset_inline: 4dp) @wire(headless::Slider::Track); text("End", inset_end: 2dp) @wire(headless::Slider::Thumb) }"#,
        r#"slider { row @wire(headless::Slider::Track) as part track; row @wire(headless::Slider::Fill) as part fill; row @wire(headless::Slider::Thumb) as part thumb }"#,
        r#"switch { text("Resting") @wire(headless::Switch::Trigger); text("Hidden", display: .none) }"#,
        r#"switch { if show { text("First") @wire(headless::Switch::Trigger) } else { text("Second") @wire(headless::Switch::Trigger) } }"#,
        r#"stack { row; row }"#,
        r#"hud_layer { row; row }"#,
        r#"menu_bar { row; row }"#,
        r#"toast_viewport { row @wire(headless::ToastViewport::Item); row }"#,
        r#"dialog { row @wire(headless::Dialog::Content); row }"#,
        r#"popover { row @wire(headless::Popover::Content); row }"#,
        r#"tooltip { row @wire(headless::Tooltip::Trigger); row }"#,
        r#"menu { row @wire(headless::Menu::Content); row }"#,
        r#"drawer { row @wire(headless::Drawer::Content); row }"#,
        r#"sheet { row @wire(headless::Sheet::Content); row }"#,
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
        scroll_view &shelf(key: "shelf", axis: .y, w: 280px, h: 140px) @wire(headless::ScrollBar::Viewport) as export part viewport {
            row &chart(key: "chart", w: 280px, h: 420px)
        }
    "#;
    let track = r#"
        row &latitude(key: "latitude", w: 12px) @wire(headless::ScrollBar::Track) as export part track {
            row(key: "latitude-grip", w: 8px) @wire(headless::ScrollBar::Thumb) as export part thumb
        }
    "#;
    let slides = "row @wire(headless::Carousel::Slide) as part slide; col @wire(headless::Carousel::Slide) as part slide";
    let panels = r#"row(display: .none) @wire(headless::Tabs::Tab); row(item_key: "one") @wire(headless::Tabs::Panel) as part panel; col(item_key: "two") @wire(headless::Tabs::Panel) as part panel"#;
    let states = r#"row(display: .none) @wire(headless::Combobox::Input); row(display: .none) @wire(headless::Combobox::Content); text("Loading") @wire(headless::Combobox::Loading) as part loading; text("Empty") @wire(headless::Combobox::Empty) as part empty"#;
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
            "carousel { for i in [1, 2] key i { row @wire(headless::Carousel::Slide) as part slide } }".into(),
            false,
        ),
        (format!("tabs {{ {panels} }}"), false),
        (format!("tabs {{ {panels}; text(\"Label\") }}"), true),
        (format!("combobox {{ {states} }}"), false),
        (format!("combobox {{ {states}; text(\"Label\") }}"), true),
        (
            "select(open: true) { row @wire(headless::Select::Trigger) as part trigger; col @wire(headless::Select::Content) as part content }".into(),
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
            r#"listbox { for i in [1, 2] key i { text(f"{i}", offset_inline: 4dp) } }"#,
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
fn removed_layout_names_suggest_canonical_properties() {
    for (property, suggestion) in [
        ("offset_x", "use `offset_inline` for layout placement"),
        ("offset_y", "use `offset_block` for layout placement"),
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

    // 4. overlay_dismiss_deadlock catches duplicate simultaneous close wires, allows mutually exclusive branches and close actions.
    let dup_close = check(
        "export component Sheet() wraps headless::Dialog { col { row @wire(headless::Dialog::Content); button @wire(headless::Dialog::Close) as part close; button @wire(headless::Dialog::Close) as part close } }\n",
        "",
    );
    assert_eq!(
        lint(&dup_close, "overlay_dismiss_deadlock"),
        Some(Severity::Warning)
    );
    let branch_close = check(
        "export component Sheet(alt: Bool) wraps headless::Dialog { col { row @wire(headless::Dialog::Content); if alt { button @wire(headless::Dialog::Close) as part close } else { button @wire(headless::Dialog::Close) as part close } } }\n",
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

#[test]
fn unbounded_fr_in_intrinsic_flex_and_unclipped_fr_text_overflow_catch_kpi_traps() {
    // 1. Classic "$84,120" trap: `row { col(w: 1fr) { text("$84,120") } }` inside default `col`
    // (whose default `align_x` is `.start`, not `.stretch`) triggers `unbounded_fr_in_intrinsic_flex`.
    let implicit_src =
        r#"export component App() { col { row { col(w: 1fr) { text("$84,120") } } } }"#;
    let implicit_row = check(implicit_src, "");
    assert!(
        implicit_row.fretb.is_some(),
        "{:#?}",
        implicit_row.diagnostics
    );
    let implicit_hits: Vec<_> = implicit_row
        .diagnostics
        .iter()
        .filter(|d| d.code == "unbounded_fr_in_intrinsic_flex")
        .collect();
    assert_eq!(implicit_hits.len(), 1, "{:#?}", implicit_row.diagnostics);
    assert_eq!(implicit_hits[0].severity, Severity::Warning);
    let (start, end) = implicit_hits[0].span.expect("diagnostic span");
    let full = format!("@fret(1)\n{implicit_src}");
    assert!(
        full[start as usize..end as usize].starts_with("col(w: 1fr)"),
        "span should target offending child: {:?}",
        &full[start as usize..end as usize]
    );
    assert!(
        implicit_hits[0]
            .suggestion
            .as_deref()
            .is_some_and(|s| s.contains("flex_fit(1)") && s.contains("align_x: .stretch")),
        "{:#?}",
        implicit_row.diagnostics
    );

    // Explicit `.fit` flex parents trigger on both horizontal (`row`) and vertical (`col`) main axes,
    // even when the child has descendants, with source/axis-accurate suggestions (P2-10).
    for (source, expected_snippet, forbidden_snippet) in [
        (
            r#"export component App() { row(w: .fit) { col(w: 1fr, overflow: .clip) { text("$84,120") } } }"#,
            "replace the parent row's intrinsic width",
            "align_x: .stretch",
        ),
        (
            r#"export component App() { col(h: .fit) { row(h: .fill) { text("Body") } } }"#,
            "replace the parent col's intrinsic height",
            "align_y: .stretch",
        ),
        (
            r#"export component App() { row { col { row(h: 1fr) { text("Body") } } } }"#,
            "align_y: .stretch on the enclosing row",
            "align_x: .stretch",
        ),
        (
            r#"export component App() { flow(dir: .col, h: .fit) { row(h: 1fr) { text("Body") } } }"#,
            "replace the parent flow's intrinsic height",
            "parent col",
        ),
    ] {
        let out = check(source, "");
        assert!(out.fretb.is_some(), "{source}: {:#?}", out.diagnostics);
        let hits: Vec<_> = out
            .diagnostics
            .iter()
            .filter(|d| d.code == "unbounded_fr_in_intrinsic_flex")
            .collect();
        assert_eq!(hits.len(), 1, "{source}: {:#?}", out.diagnostics);
        assert_eq!(hits[0].severity, Severity::Warning);
        let suggestion = hits[0].suggestion.as_deref().unwrap_or_default();
        assert!(
            suggestion.contains(expected_snippet) && !suggestion.contains(forbidden_snippet),
            "{source}: suggestion `{suggestion}` expected `{expected_snippet}` without `{forbidden_snippet}`"
        );
    }

    // 2. Bounded row (`w: 100%`) clears `unbounded_fr_in_intrinsic_flex`,
    //    but unclipped `col(w: 1fr) { text("$84,120") }` still triggers `unclipped_fr_text_overflow`.
    let bounded_src =
        r#"export component App() { row(w: 100%) { col(w: 1fr) { text("$84,120") } } }"#;
    let bounded_unclipped = check(bounded_src, "");
    assert!(
        bounded_unclipped.fretb.is_some(),
        "{:#?}",
        bounded_unclipped.diagnostics
    );
    assert_eq!(bounded_unclipped.diagnostics.len(), 1);
    assert_eq!(
        bounded_unclipped.diagnostics[0].code,
        "unclipped_fr_text_overflow"
    );
    assert_eq!(bounded_unclipped.diagnostics[0].severity, Severity::Warning);
    let (ts, te) = bounded_unclipped.diagnostics[0].span.expect("text span");
    let full_bounded = format!("@fret(1)\n{bounded_src}");
    assert!(
        full_bounded[ts as usize..te as usize].starts_with(r#"text("$84,120")"#),
        "span should target text leaf: {:?}",
        &full_bounded[ts as usize..te as usize]
    );

    // Zero-min `clamp(0dp, 1fr, 200dp)` also triggers `unclipped_fr_text_overflow`.
    let zero_min_clamp = check(
        r#"export component App() { row(w: 100%) { col(w: clamp(0dp, 1fr, 200dp)) { text("$84,120") } } }"#,
        "",
    );
    assert!(zero_min_clamp.fretb.is_some());
    assert_eq!(
        lint(&zero_min_clamp, "unclipped_fr_text_overflow"),
        Some(Severity::Warning),
        "{:#?}",
        zero_min_clamp.diagnostics
    );

    // 3. Valid remediation patterns and non-traps compile cleanly to `.fretb` with zero errors & warnings.
    for (label, source) in [
        (
            "truncate_true",
            r#"export component App() { row(w: 100%) { col(w: 1fr) { text("$84,120", truncate: true) } } }"#,
        ),
        (
            "overflow_wrap_anywhere",
            r#"export component App() { row(w: 100%) { col(w: 1fr) { text("$84,120", overflow_wrap: .anywhere) } } }"#,
        ),
        (
            "inherited_overflow_wrap_anywhere",
            r#"export component App() { row(w: 100%) { col(w: 1fr, overflow_wrap: .anywhere) { text("$84,120") } } }"#,
        ),
        (
            "overflow_clip_on_fr_container",
            r#"export component App() { row(w: 100%) { col(w: 1fr, overflow: .clip) { text("$84,120") } } }"#,
        ),
        (
            "positive_min_clamp",
            r#"export component App() { row(w: 100%) { col(w: clamp(80dp, 1fr, .unbounded)) { text("$84,120") } } }"#,
        ),
        (
            "stretched_enclosing_col",
            r#"export component App() { col(align_x: .stretch) { row { col(w: 1fr, overflow: .clip) { text("$84,120") } } } }"#,
        ),
        (
            "flex_fit_in_intrinsic_row",
            r#"export component App() { col { row { col(w: flex_fit(1)) { text("$84,120") } } } }"#,
        ),
        (
            "component_root_layout_spread",
            r#"export component Card(...root: Props<Layout>) { row(...root) { col(w: 1fr, overflow: .clip) { text("x") } } }"#,
        ),
        (
            "cross_axis_fr_on_col_child",
            r#"export component App() { col(w: .fit) { row(w: 1fr) { text("ok") } } }"#,
        ),
        (
            "grid_tracks_not_flex",
            r#"export component App() { grid(w: 100%, cols: [1fr, 1fr]) { col(w: 1fr) { text("$84,120") } } }"#,
        ),
        (
            "correlated_ternary_fit_and_fr",
            r#"export component App(fit: Bool) { row(w: fit ? .fit : 1fr) { col(w: fit ? .fit : 1fr, overflow: .clip) { text("ok") } } }"#,
        ),
        (
            "skin_truth_table_coverage",
            r#"skin SafeText(compact: Bool = false) {
    when !compact { overflow_wrap: .anywhere }
    when compact { truncate: true }
}
export component App(compact: Bool) { row(w: 100%) { col(w: 1fr) { text("$84,120", skin: SafeText(compact: compact)) } } }"#,
        ),
    ] {
        let out = check(source, "");
        assert!(
            out.fretb.is_some(),
            "{label}: negative case must compile cleanly: {:#?}",
            out.diagnostics
        );
        assert!(
            out.diagnostics.is_empty(),
            "{label}: expected 0 diagnostics, got: {:#?}",
            out.diagnostics
        );
    }

    // 4. Manifest lint-level overrides work (`deny` upgrades to Error, `allow` silences).
    let denied = check(
        r#"export component App() { col { row { col(w: 1fr) { text("$84,120") } } } }"#,
        "unbounded_fr_in_intrinsic_flex = 'deny'\nunclipped_fr_text_overflow = 'deny'\n",
    );
    assert_eq!(
        lint(&denied, "unbounded_fr_in_intrinsic_flex"),
        Some(Severity::Error)
    );
    assert_eq!(
        lint(&denied, "unclipped_fr_text_overflow"),
        Some(Severity::Error)
    );
    let allowed = check(
        r#"export component App() { col { row { col(w: 1fr) { text("$84,120") } } } }"#,
        "unbounded_fr_in_intrinsic_flex = 'allow'\nunclipped_fr_text_overflow = 'allow'\n",
    );
    assert!(allowed.fretb.is_some());
    assert!(allowed.diagnostics.is_empty(), "{:#?}", allowed.diagnostics);
}

#[test]
fn unbounded_fr_and_unclipped_text_p1_p2_matrix_contracts() {
    let assert_clean = |label: &str, source: &str| {
        let out = check(source, "");
        assert!(
            out.fretb.is_some(),
            "{label}: must compile cleanly to .fretb: {:#?}",
            out.diagnostics
        );
        let hits: Vec<_> = out
            .diagnostics
            .iter()
            .filter(|d| {
                matches!(
                    d.code.as_str(),
                    "unbounded_fr_in_intrinsic_flex" | "unclipped_fr_text_overflow"
                ) || d.severity == Severity::Error
            })
            .collect();
        assert!(
            hits.is_empty(),
            "{label}: expected zero errors and zero fr/overflow warnings, got: {:#?}",
            out.diagnostics
        );
    };
    let assert_hit = |label: &str, source: &str, rule: &str, count: usize| {
        let out = check(source, "");
        assert!(
            out.fretb.is_some(),
            "{label}: must compile cleanly to .fretb: {:#?}",
            out.diagnostics
        );
        let hits: Vec<_> = out.diagnostics.iter().filter(|d| d.code == rule).collect();
        assert_eq!(
            hits.len(),
            count,
            "{label}: expected {count} `{rule}` diagnostics, got: {:#?}",
            out.diagnostics
        );
        for d in hits {
            assert_eq!(d.severity, Severity::Warning, "{label}: {d:#?}");
        }
    };

    // --- P1-1: Conditional when/skin sizing, flow dir, align_x, wrap ---
    assert_hit(
        "p1_1_when_parent_fit",
        r#"export component App(compact: Bool) { row(w: 240dp) { when compact { w: .fit }; col(w: 1fr, overflow: .clip) { text("KPI") } } }"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );
    assert_hit(
        "p1_1_when_child_fr",
        r#"export component App(compact: Bool) { row(w: .fit) { col(w: 120dp, overflow: .clip) { when compact { w: 1fr }; text("KPI") } } }"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );
    assert_clean(
        "p1_1_mutually_exclusive_when_parent_child",
        r#"export component App(compact: Bool) { row(w: 240dp) { when compact { w: .fit }; col(w: 120dp, overflow: .clip) { when !compact { w: 1fr }; text("KPI") } } }"#,
    );
    assert_clean(
        "p1_1_complementary_definite_skin_branches",
        r#"skin S(compact: Bool = false) {
    when compact { w: 120dp }
    when !compact { w: 240dp }
}
export component App(compact: Bool) { col { row(skin: S(compact: compact)) { col(w: 1fr, overflow: .clip) { text("KPI") } } } }"#,
    );
    assert_hit(
        "p1_1_conditional_flow_dir",
        r#"export component App(compact: Bool) { flow(dir: .row, w: 1fr, h: .fit) { when compact { dir: .col }; col(h: 1fr) { text("KPI") } } }"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );
    assert_hit(
        "p1_1_conditional_align_x_drop",
        r#"export component App(compact: Bool) { col(w: 320dp, align_x: .stretch) { when compact { align_x: .start }; row { col(w: 1fr, overflow: .clip) { text("KPI") } } } }"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );

    // --- P1-2: Component call sites resolve effective root sizing (defaults + post-spread locks) ---
    assert_clean(
        "p1_2_post_spread_lock_prevents_fp",
        r#"component Fixed(...root: Props<Layout>) { col(...root, w: 120dp) { text("ok") } }
export component App() { row(w: .fit) { Fixed(w: 1fr) } }"#,
    );
    assert_hit(
        "p1_2_default_fr_root_fires",
        r#"component Flexible() { col(w: 1fr, overflow: .clip) { text("KPI") } }
export component App() { row(w: .fit) { Flexible() } }"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );
    assert_clean(
        "p1_2_default_param_fit_root_quiet",
        r#"component HudLabel(heading: Bool = false) { row(w: heading ? .fill : .fit) { text("ok") } }
export component App() { row(w: .fit) { HudLabel() } }"#,
    );
    assert_hit(
        "p1_2_explicit_param_fill_root_fires",
        r#"component HudLabel(heading: Bool = false) { row(w: heading ? .fill : .fit) { text("ok") } }
export component App() { row(w: .fit) { HudLabel(heading: true) } }"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );

    // --- P1-3: Slot host with ...root spread substitutes call-site args & preserves post-spread locks ---
    assert_hit(
        "p1_3_slot_spread_fit_call_site",
        r#"component Strip(...root: Props<Layout>) { row(...root) { slot body } }
export component App() { Strip(w: .fit) { fill body { col(w: 1fr, overflow: .clip) { text("KPI") } } } }"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );
    assert_clean(
        "p1_3_slot_spread_definite_call_site",
        r#"component Strip(...root: Props<Layout>) { row(...root) { slot body } }
export component App() { Strip(w: 320dp) { fill body { col(w: 1fr, overflow: .clip) { text("KPI") } } } }"#,
    );
    assert_hit(
        "p1_3_slot_post_spread_fit_lock",
        r#"component LockedStrip(...root: Props<Layout>) { row(...root, w: .fit) { slot body } }
export component App() { LockedStrip(w: 320dp) { fill body { col(w: 1fr, overflow: .clip) { text("KPI") } } } }"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );
    assert_hit(
        "p1_3_default_slot_spread_fit_call_site",
        r#"component Strip(...root: Props<Layout>) { row(...root) { slot } }
export component App() { Strip(w: .fit) { col(w: 1fr, overflow: .clip) { text("KPI") } } }"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );
    assert_hit(
        "p1_3_nested_pct_slot_inherits_call_site_fit",
        r#"component Card(...root: Props<Layout>) { col(...root) { row(w: 100%) { slot body } } }
export component App() { Card(w: .fit) { fill body { col(w: 1fr, overflow: .clip) { text("KPI") } } } }"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );
    assert_clean(
        "p1_3_nested_pct_slot_inherits_call_site_definite",
        r#"component Card(...root: Props<Layout>) { col(...root) { row(w: 100%) { slot body } } }
export component App() { Card(w: 320dp) { fill body { col(w: 1fr, overflow: .clip) { text("KPI") } } } }"#,
    );

    // --- P1-4: Severity-aware dedup with empty_stretch_in_fit never downgrades deny/forbid ---
    let empty_fr_src = r#"export component App() { row(w: .fit) { frame(w: 1fr) } }"#;
    let warn_tie = check(empty_fr_src, "");
    assert!(warn_tie.fretb.is_some());
    assert_eq!(
        lint(&warn_tie, "empty_stretch_in_fit"),
        Some(Severity::Warning)
    );
    assert_eq!(lint(&warn_tie, "unbounded_fr_in_intrinsic_flex"), None);

    for level in ["deny", "forbid"] {
        let out = check(
            empty_fr_src,
            &format!("empty_stretch_in_fit = 'warn'\nunbounded_fr_in_intrinsic_flex = '{level}'\n"),
        );
        assert!(out.fretb.is_none(), "{level}: must fail compilation");
        assert_eq!(
            lint(&out, "unbounded_fr_in_intrinsic_flex"),
            Some(Severity::Error),
            "{level}: {:#?}",
            out.diagnostics
        );
        assert_eq!(
            lint(&out, "empty_stretch_in_fit"),
            None,
            "{level}: should not duplicate lower-severity warning: {:#?}",
            out.diagnostics
        );
    }
    let allow_empty = check(empty_fr_src, "empty_stretch_in_fit = 'allow'\n");
    assert_eq!(
        lint(&allow_empty, "unbounded_fr_in_intrinsic_flex"),
        Some(Severity::Warning)
    );

    // --- P1-5: AxisSupply::DependsOnParent for `%` and cross-axis `Fr`/`.fill` ---
    assert_hit(
        "p1_5_percent_under_fit_ancestor",
        r#"export component App() { col(w: .fit) { row(w: 100%) { col(w: 1fr, overflow: .clip) { text("KPI") } } } }"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );
    assert_hit(
        "p1_5_ternary_percent_under_fit_ancestor",
        r#"export component App(compact: Bool) { col(w: .fit) { row(w: compact ? 100% : 240dp) { col(w: compact ? 1fr : 120dp, overflow: .clip) { text("KPI") } } } }"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );
    assert_hit(
        "p1_5_cross_axis_fr_under_fit_ancestor",
        r#"export component App() { col(w: .fit) { row(w: 1fr) { col(w: 1fr, overflow: .clip) { text("KPI") } } } }"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );
    assert_clean(
        "p1_5_percent_under_definite_ancestor",
        r#"export component App() { col(w: 320dp) { row(w: 100%) { col(w: 1fr, overflow: .clip) { text("KPI") } } } }"#,
    );
    assert_hit(
        "p1_5_zero_min_bounded_fit_ancestor_propagates",
        r#"export component App() { col(w: clamp(0dp, .fit, 320dp)) { row(w: 100%) { col(w: 1fr, overflow: .clip) { text("KPI") } } } }"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );
    assert_hit(
        "p1_5_positive_min_bounded_fit_direct_flex_main_still_fires",
        r#"export component App() { row(w: clamp(176dp, .fit, 320dp)) { frame(w: 200dp); col(w: 1fr, overflow: .clip) { text("KPI") } } }"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );
    assert_clean(
        "p1_5_positive_min_bounded_fit_cross_axis_popup_quiet",
        r#"export component App() { scroll_view(w: clamp(176dp, .fit, 320dp), h: 200dp, axis: .y) { row(w: 1fr) { col(w: 1fr, overflow: .clip) { text("KPI") } } } }"#,
    );

    // --- P2-1: Explicit non-stretch self_align overrides parent stretch; token aspect_ratio ---
    assert_hit(
        "p2_1_self_align_overrides_parent_stretch",
        r#"export component App() { col(w: 320dp, align_x: .stretch) { row(self_align_x: .start) { col(w: 1fr, overflow: .clip) { text("KPI") } } } }"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );
    assert_clean(
        "p2_1_aspect_ratio_with_token_length",
        r#"tokens Metrics { h: Length = 80dp }
export component App() { col(w: 320dp) { row(h: $Metrics.h, aspect_ratio: 2.0) { col(w: 1fr, overflow: .clip) { text("KPI") } } } }"#,
    );

    // --- P2-2: Zero-arg function call in clamp min is NOT treated as zero ---
    assert_clean(
        "p2_2_zero_arg_fn_min_in_clamp",
        r#"fn minimum() -> Length = 120dp
export component App() { row(w: 100%) { col(w: clamp(minimum(), 1fr, .unbounded)) { text("$84,120") } } }"#,
    );

    // --- P2-3: same_simple_expr length/token comparisons + deep non-conflicting ternary ---
    assert_clean(
        "p2_3_correlated_viewport_length_comparison",
        r#"export component App() { row(w: 100vw < 600dp ? .fit : 1fr) { col(w: 100vw < 600dp ? 120dp : 1fr, overflow: .clip) { text("ok") } } }"#,
    );
    assert_clean(
        "p2_3_correlated_view_field_comparison",
        r#"export component App() { row(w: $view.w < 600dp ? .fit : 1fr) { col(w: $view.w < 600dp ? 120dp : 1fr, overflow: .clip) { text("ok") } } }"#,
    );

    // --- P2-4: overflow_wrap reset by text_style, token, typography_boundary, and @portal ---
    assert_hit(
        "p2_4_text_style_normal_resets_inherited_anywhere",
        r#"export component App() { row(w: 100%) { col(w: 1fr, overflow_wrap: .anywhere) { text("KPI", text_style: { overflow_wrap: .normal }) } } }"#,
        "unclipped_fr_text_overflow",
        1,
    );
    assert_hit(
        "p2_4_text_style_token_normal_resets_inherited_anywhere",
        r#"tokens Typography { norm: TextStyle = { overflow_wrap: .normal } }
export component App() { row(w: 100%) { col(w: 1fr, overflow_wrap: .anywhere) { text("KPI", text_style: $Typography.norm) } } }"#,
        "unclipped_fr_text_overflow",
        1,
    );
    assert_hit(
        "p2_4_typography_boundary_reset",
        r#"export component App() { row(w: 100%) { col(w: 1fr, overflow_wrap: .anywhere) { text("KPI", typography_boundary: .reset) } } }"#,
        "unclipped_fr_text_overflow",
        1,
    );
    assert_hit(
        "p2_4_portal_resets_inherited_overflow_wrap",
        r#"export component App() { stack &host @portal_host(space: .surface, clip: .surface, modal: .surface) { col(w: 100%, overflow_wrap: .anywhere) { row(w: 100%) @portal(to: &host) { col(w: 1fr) { text("KPI") } } } } }"#,
        "unclipped_fr_text_overflow",
        1,
    );

    // --- P2-5: Higher-priority `when { truncate: false }` punches a hole in complementary guard ---
    assert_hit(
        "p2_5_when_truncate_false_override",
        r#"export component App(v: Bool, force: Bool) { row(w: 100%) { col(w: 1fr) { text("KPI", truncate: !v, overflow_wrap: v ? .anywhere : .normal) { when force { truncate: false } } } } }"#,
        "unclipped_fr_text_overflow",
        1,
    );
    assert_clean(
        "p2_5_complementary_guard_without_hole",
        r#"export component App(v: Bool) { row(w: 100%) { col(w: 1fr) { text("KPI", truncate: !v, overflow_wrap: v ? .anywhere : .normal) } } }"#,
    );

    // --- P2-6: Dynamic wrap with reachable .nowrap still triggers ---
    assert_hit(
        "p2_6_dynamic_wrap_reachable_nowrap",
        r#"export component App(wide: Bool) { row(w: 100dp, wrap: wide ? .wrap : .nowrap) { col(w: 1fr) { text("$84,120") } } }"#,
        "unclipped_fr_text_overflow",
        1,
    );
    assert_clean(
        "p2_6_static_wrap_quiet",
        r#"export component App() { row(w: 100dp, wrap: .wrap) { col(w: 1fr) { text("$84,120") } } }"#,
    );

    // --- P2-7: Effective max_lines >= 1 provides horizontal clip protection ---
    assert_clean(
        "p2_7_max_lines_1_protects",
        r#"export component App() { row(w: 100%) { col(w: 1fr) { text("$84,120", max_lines: 1) } } }"#,
    );
    assert_clean(
        "p2_7_max_lines_2_protects",
        r#"export component App() { row(w: 100%) { col(w: 1fr) { text("$84,120", max_lines: 2) } } }"#,
    );
    assert_hit(
        "p2_7_max_lines_null_does_not_protect",
        r#"export component App() { row(w: 100%) { col(w: 1fr) { text("$84,120", max_lines: null) } } }"#,
        "unclipped_fr_text_overflow",
        1,
    );

    // --- P2-8: spacer() default 1fr and spacer(len: ...) across display: .contents and flow ---
    for (label, source) in [
        (
            "p2_8_bare_spacer_in_fit_row",
            r#"export component App() { row(w: .fit) { spacer() } }"#,
        ),
        (
            "p2_8_spacer_len_through_contents",
            r#"export component App() { row(w: .fit) { frame(display: .contents) { spacer(len: 1fr) } } }"#,
        ),
        (
            "p2_8_bare_spacer_in_flow_row",
            r#"export component App() { flow(dir: .row, w: .fit) { spacer() } }"#,
        ),
        (
            "p2_8_bare_spacer_in_fit_col",
            r#"export component App() { col(h: .fit) { spacer() } }"#,
        ),
    ] {
        assert_hit(label, source, "unbounded_fr_in_intrinsic_flex", 1);
    }
    assert_clean(
        "p2_8_fixed_spacer_len_quiet",
        r#"export component App() { row(w: .fit) { spacer(len: 12dp) } }"#,
    );

    // --- P2-9: Unconditionally display: .none nodes and their descendants are skipped ---
    assert_clean(
        "p2_9_display_none_skips_unbounded_and_overflow",
        r#"export component App() { row(w: .fit) { col(w: 1fr, display: .none) { text("$84,120") } } }"#,
    );
    assert_clean(
        "p2_9_display_none_in_bounded_row_skips_overflow",
        r#"export component App() { row(w: 100%) { col(w: 1fr, display: .none) { text("$84,120") } } }"#,
    );

    // --- Context provide/consume orientation propagation (e.g. SortableRoot / SortableList) ---
    assert_clean(
        "context_provide_vertical_resolves_definite",
        r#"enum Dir { Vertical, Horizontal }
context list_dir: Dir = .Vertical
component ListRoot(dir: Dir = .Vertical) {
    col(w: 320dp) {
        provide list_dir: dir
        slot
    }
}
component ListBucket() {
    consume list_dir as cur_dir
    let vertical = cur_dir == .Vertical
    flow(dir: vertical ? .col : .row, wrap: false, w: vertical ? 100% : .fit) {
        slot
    }
}
export component App() {
    ListRoot(dir: .Vertical) {
        ListBucket() {
            row(w: 100%) { text("Task", w: 1fr, truncate: true) }
        }
    }
}"#,
    );
    assert_hit(
        "context_provide_horizontal_catches_intrinsic_fit",
        r#"enum Dir { Vertical, Horizontal }
context list_dir: Dir = .Vertical
component ListRoot(dir: Dir = .Vertical) {
    col(w: 320dp) {
        provide list_dir: dir
        slot
    }
}
component ListBucket() {
    consume list_dir as cur_dir
    let vertical = cur_dir == .Vertical
    flow(dir: vertical ? .col : .row, wrap: false, w: vertical ? 100% : .fit) {
        slot
    }
}
export component App() {
    ListRoot(dir: .Horizontal) {
        ListBucket() {
            row(w: 100%) { col(w: 1fr, overflow: .clip) { text("Task") } }
        }
    }
}"#,
        "unbounded_fr_in_intrinsic_flex",
        1,
    );
}

#[test]
fn size_shorthands_preserve_fractional_axis_provenance() {
    for (sizing, count) in [
        ("at_most(320dp)", 1),
        ("clamp(0dp,.fit,320dp)", 1),
        ("at_least(24dp,80dp)", 0),
        ("clamp(24dp,80dp,.unbounded)", 0),
    ] {
        let out = check(
            &format!("export component App() {{ col {{ row(w:{sizing}) {{ col(w:1fr) }} }} }}"),
            "",
        );
        assert!(out.fretb.is_some(), "{sizing} {:?}", out.diagnostics);
        assert_eq!(
            out.diagnostics
                .iter()
                .filter(|d| d.code == "unbounded_fr_in_intrinsic_flex")
                .count(),
            count,
            "{sizing}"
        );
    }
}

#[test]
fn grid_lanes_stacking_axis_is_always_intrinsic_for_fractional_items() {
    for (label, source, expected_count) in [
        (
            "cols_vertical_stacking_rejects_h_1fr",
            "export component App() { grid_lanes(w: 400dp, h: 400dp, cols: [1fr, 1fr]) { frame(h: 1fr) } }",
            1,
        ),
        (
            "cols_vertical_stacking_allows_track_axis_w_1fr",
            "export component App() { grid_lanes(w: 400dp, h: 400dp, cols: [1fr, 1fr]) { frame(w: 1fr, h: 80dp) } }",
            0,
        ),
        (
            "dir_row_horizontal_stacking_rejects_w_1fr",
            "export component App() { grid_lanes(w: 400dp, h: 400dp, dir: .row, rows: [1fr, 1fr]) { frame(w: 1fr) } }",
            1,
        ),
        (
            "dir_row_horizontal_stacking_allows_track_axis_h_1fr",
            "export component App() { grid_lanes(w: 400dp, h: 400dp, dir: .row, rows: [1fr, 1fr]) { frame(w: 80dp, h: 1fr) } }",
            0,
        ),
        (
            "normal_rows_only_horizontal_stacking_rejects_w_1fr",
            "export component App() { grid_lanes(w: 400dp, h: 400dp, rows: [1fr, 1fr]) { frame(w: 1fr) } }",
            1,
        ),
    ] {
        let out = check(source, "");
        assert!(out.fretb.is_some(), "{label}: {:?}", out.diagnostics);
        assert_eq!(
            out.diagnostics
                .iter()
                .filter(|d| d.code == "unbounded_fr_in_intrinsic_flex")
                .count(),
            expected_count,
            "{label}: {:?}",
            out.diagnostics
        );
    }
}
