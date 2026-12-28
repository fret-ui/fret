use super::*;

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
        r#"slider { text("Start", offset_x: 4dp) @wire(headless::Slider::Track); text("End", inset_end: 2dp) @wire(headless::Slider::Thumb) }"#,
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
