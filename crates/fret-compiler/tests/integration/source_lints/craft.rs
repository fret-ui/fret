use super::{Severity, assert_output_lint_count, check, lint};

fn check_rule(rule: &str, source: &str, count: usize) {
    let output = check(source, &format!("{rule} = 'warn'"));
    assert_output_lint_count(source, &output, rule, count);
}

#[test]
fn resting_gradient_masks_state_color_on_inline_and_composed_surfaces() {
    check_rule(
        "border_color_masked_by_gradient",
        r#"
        skin Resting {
            border_width: 2dp
            border_gradient: linear_gradient(0deg, [(#fff, 0%), (#000, 100%)])
        }
        skin HiddenFeedback {
            ...Resting
            when .focus_visible { border_color: #333 }
        }
        export component App() {
            row {
                frame(skin: Resting) { when .hover { border_color: #333 } }
                frame(skin: HiddenFeedback)
                frame(border_width: 2dp, border_gradient: linear_gradient(0deg, [(#fff, 0%), (#000, 100%)])) {
                    when .pressed { border_color: #333 }
                }
            }
        }
        "#,
        3,
    );
}

#[test]
fn gradient_overrides_cover_the_entire_state_and_resting_null_stays_clean() {
    check_rule(
        "border_color_masked_by_gradient",
        r#"
        skin Resting {
            border_width: 2dp
            border_gradient: linear_gradient(0deg, [(#fff, 0%), (#000, 100%)])
        }
        skin Feedback {
            ...Resting
            when .hover { border_color: #333; border_gradient: null }
            when .selected {
                border_color: #aaa
                border_gradient: linear_gradient(0deg, [(#aaa, 0%), (#fff, 100%)])
            }
        }
        skin Selected {
            when .selected { border_color: #aaa }
        }
        export component App() {
            row {
                frame(skin: Feedback)
                frame(skin: Resting) {
                    when .pressed { border_color: #fff }
                    when .pressed && .hover { border_gradient: null }
                    when .pressed && !.hover { border_gradient: null }
                }
                frame(border_width: 2dp, border_gradient: null) {
                    when .hover { border_color: #333 }
                }
                frame(skin: [Selected, Resting]) {
                    when .selected && !.pressed {
                        border_color: #aaa
                        border_gradient: linear_gradient(0deg, [(#aaa, 0%), (#fff, 100%)])
                    }
                }
            }
        }
        "#,
        0,
    );
}

#[test]
fn craft_checks_are_independent_opt_ins() {
    let source = r#"
export component App(side: String, active: Bool) {
    event choose()
    col(role: .status, a11y_label: "Notice", hit: .none) {
        text("Title")
        text("Description")
        row(role: .listbox, w: 272dp, border_color: #fff) {
            on press => emit self::choose()
            when .pressed { bg: #123 }
            when active { bg: #456 }
        }
        frame { when .disabled { border_width: 2px } }
    }
}
"#;
    let defaults = check(
        source,
        "unbounded_popup_width='deny'\npressed_shadowed_by_selection='deny'\nunprojected_control_pseudo='deny'\nno_raw_color='allow'",
    );
    assert!(
        defaults.diagnostics.is_empty(),
        "{:?}",
        defaults.diagnostics
    );
    for rule in [
        "string_semantic_prop",
        "unbounded_popup_content_width",
        "pressed_shadowed_by_state",
        "border_color_without_border_width",
        "state_border_width_shift",
        "dead_hit_none_pseudo",
        "dead_press_on_primitive",
        "live_region_label_masks_body",
    ] {
        check_rule(rule, source, 1);
        for (level, expected) in [("allow", None), ("deny", Some(Severity::Error))] {
            let output = check(source, &format!("{rule} = '{level}'"));
            assert_eq!(
                lint(&output, rule),
                expected,
                "{rule}: {:?}",
                output.diagnostics
            );
            assert_eq!(
                output.fretb.is_some(),
                expected.is_none(),
                "{rule}: {:?}",
                output.diagnostics
            );
        }
    }
}

#[test]
fn semantic_choices_include_public_generic_struct_fields_and_parameters() {
    let rule = "string_semantic_prop";
    check_rule(
        rule,
        r#"
type Choice<T> = T
export struct MenuItem<T> { variant: String, kind: Choice<String>, pattern: String, size: T }
export component App(side: String, presentation: String, pattern: String, appearance: String) { text(side) }
"#,
        7,
    );
    check_rule(
        rule,
        r#"
export enum Side { Start, End }
struct Local { kind: String }
export(package) struct Internal { appearance: String }
export struct Item { side: Side, label: String }
component Private(pattern: String) { text(pattern) }
export component App(side: Side, description: String) { text(description) }
"#,
        0,
    );
}

#[test]
fn popup_content_checks_direct_fills_roles_and_controller_parts() {
    let rule = "unbounded_popup_content_width";
    let source = r#"
component Panel() { col { slot content } }
component Overlay() { col { slot popup; slot content } }
component Picker() wraps headless::Popover {
    col {
        row(w: 120dp) @wire(headless::Popover::Trigger) as part trigger
        frame(w: clamp(184dp, 94%, 288dp)) @wire(headless::Popover::Content) as export part content: Skin<Paint>
    }
}
export component App() {
    col {
        Overlay {
            fill popup { col(w: 272dp) }
            fill content { frame(w: 300px) { row(w: 10dp) } }
        }
        Panel { fill content { col(w: 240dp) } }
        frame(role: .listbox, w: 200dp)
        frame(role: .menu, w: 300dp)
        frame(role: .dialog, w: clamp(180dp, .fit, 100vw))
        Picker
    }
}
"#;
    check_rule(rule, source, 6);
    check_rule(
        rule,
        &source
            .replace("272dp", "clamp(0dp, 272dp, 100vw)")
            .replace("300px", "100%")
            .replace("184dp", "0dp")
            .replace("200dp", ".fit")
            .replace("300dp", "100vw")
            .replace("180dp", "0px"),
        0,
    );
    let original = "export component App() { frame(role: .dialog, w: 300dp) }";
    let output = check(
        original,
        "unbounded_popup_content_width='warn'\nunbounded_popup_width='warn'",
    );
    assert_output_lint_count(original, &output, rule, 0);
    assert_output_lint_count(original, &output, "unbounded_popup_width", 1);
}

#[test]
fn popup_width_uses_the_effective_inline_axis_and_absolute_minimum() {
    let rule = "unbounded_popup_content_width";
    for (props, count) in [
        ("size: 300dp", 1),
        ("skin: Fixed", 1),
        ("skin: Fixed, size: .fit", 0),
        ("skin: Square, w: 100vw", 0),
        ("skin: Square", 1),
        ("w: clamp(12rem, .fit, 100vw)", 1),
        ("w: clamp(0rem, .fit, 100vw)", 0),
        ("w: clamp(10vw, .fit, 100vw)", 0),
    ] {
        check_rule(
            rule,
            &format!(
                "skin Fixed {{ w: 300dp }}\nskin Square {{ size: 240dp }}\nexport component App() {{ frame(role: .menu, {props}) }}"
            ),
            count,
        );
    }
    let source = r#"
component MenuSurface(...root: Props<Layout>) { frame(role: .menu, w: .fit, ...root) }
component Locked(...root: Props<Layout>) { frame(role: .menu, ...root, w: .fit) }
export component App() { col { MenuSurface(size: 300dp); Locked(w: 300dp) } }
"#;
    check_rule(rule, source, 1);
    check_rule(rule, &source.replace("size: 300dp", "size: .fit"), 0);
}

#[test]
fn pressed_background_tracks_order_guards_and_skin_spreads() {
    let rule = "pressed_shadowed_by_state";
    for (later, unskinned, skinned) in [
        ("when .open { bg: #000 }", 1, 1),
        ("when .hover && !.disabled { bg: #000 }", 1, 1),
        ("when chosen && .hover { bg: #000 }", 1, 1),
        ("when chosen && !.open { bg: #000 }", 1, 1),
        ("when .reduced_motion { bg: #000 }", 1, 1),
        ("when .hover { when chosen { bg: #000 } }", 1, 1),
        ("when chosen { bg: #000 }", 1, 0),
        ("when chosen && !.pressed { bg: #000 }", 0, 0),
        (
            "when chosen { bg: #000 } when chosen && .pressed { bg: #aaa }",
            0,
            0,
        ),
        (
            "when chosen { bg: #000 } when chosen && .pressed { color: #aaa }",
            1,
            0,
        ),
        ("when .disabled { bg: #000 }", 0, 0),
        ("when .hover { bg: #fff }", 0, 0),
        ("when chosen { color: #000 }", 0, 0),
    ] {
        let press = "when .pressed && !.disabled { bg: #fff }";
        check_rule(
            rule,
            &format!("export component App(chosen: Bool) {{ row {{ {press} {later} }} }}"),
            unskinned,
        );
        for source in [
            format!(
                "skin Base {{ color: #abc }}\nexport component App(chosen: Bool) {{ row(skin: Base) {{ {press} {later} }} }}"
            ),
            format!(
                "skin Base {{ {press} }}\nexport component App(chosen: Bool) {{ row(skin: Base) {{ {later} }} }}"
            ),
            format!(
                "skin Base {{ {press} }}\nskin Option(chosen: Bool) {{ ...Base\n {later} }}\nexport component App(flag: Bool) {{ row(skin: Option(chosen: flag)) }}"
            ),
        ] {
            check_rule(rule, &source, skinned);
        }
    }
    check_rule(
        rule,
        "export skin Cue { when .hover { bg: #000 } when .pressed { bg: #fff } }\nexport component App() { row }",
        0,
    );
}

#[test]
fn border_color_uses_the_full_skin_stack_and_inline_widths() {
    let rule = "border_color_without_border_width";
    check_rule(
        rule,
        r#"
skin Base { border_width: 0dp }
skin Option { ...Base
    when .active { border_color: #f00 }
}
export skin Standalone { border_color: #123 }
export component App() {
    col {
        row(border_color: #fff)
        frame(skin: Option)
        row(border: { width: 0px }) { when .hover { border_color: #fff } }
    }
}
"#,
        4,
    );
    check_rule(
        rule,
        r#"
skin Base { border: { width: 1px, color: #000 } }
skin Color { when .hover { border_color: #fff } }
skin Option { ...Base
    border_color: #f00
}
export component App() {
    col {
        frame(skin: Option)
        row(skin: Color, border_width: 1dp)
        row(skin: [Base, Color])
        row(skin: Base, border_color: #f00)
        row(border_start_width: 2dp) { when .hover { border_color: #fff } }
        row { when .focused { border_width: 1px; border_color: #fff } }
    }
}
"#,
        0,
    );
}

#[test]
fn border_color_needs_a_visible_width_on_a_compatible_edge_and_guard() {
    let rule = "border_color_without_border_width";
    for side in ["top", "bottom", "left", "right", "start", "end"] {
        let color = format!("border_{side}_color: #fff");
        check_rule(
            rule,
            &format!("export component App() {{ row({color}) }}"),
            1,
        );
        check_rule(
            rule,
            &format!("export component App() {{ row({color}, border_{side}_width: 1px) }}"),
            0,
        );
    }
    let source = r#"
skin Base { border_top_width: 1px }
export component App() {
    col {
        row(border_bottom_width: 1px, border_top_color: #fff)
        row(border_start: { color: #fff }, border_end_width: 2dp)
        row { when .hover { border_width: 1px } when !.hover { border_color: #fff } }
        row(skin: Base, border_top_width: 0px, border_top_color: #fff)
    }
}
"#;
    check_rule(rule, source, 4);
    check_rule(
        rule,
        &source
            .replace("bottom_width", "y_width")
            .replace("end_width", "x_width")
            .replace("!.hover", ".hover && .focused")
            .replace("0px", "1px"),
        0,
    );
}

#[test]
fn primitive_press_checks_the_event_owner_not_just_the_enclosing_component() {
    let rule = "dead_press_on_primitive";
    for tag in [
        "row",
        "col",
        "frame",
        "stack",
        "flow",
        "grid",
        "box",
        "text(\"Toggle\")",
        "icon",
    ] {
        let source = format!(
            "action choose()\nexport component App() {{ {tag} {{ on press => emit choose() }} }}"
        );
        check_rule(rule, &source, 1);
        check_rule(rule, &source.replace("on press", "on click"), 0);
    }
    for wrapper in ["Button", "HoldButton"] {
        for part in ["part trigger", "export part trigger: Skin<Paint>"] {
            let source = format!(
                "action choose()\nexport component App() wraps headless::{wrapper} {{ col {{ frame {{ row @wire(headless::{wrapper}::Trigger) as {part} {{ on press => emit choose() }} }} }} }}"
            );
            check_rule(rule, &source, 0);
            check_rule(
                rule,
                &source
                    .replace(
                        &format!("@wire(headless::{wrapper}::Trigger) as {part}"),
                        &format!("as {}", part.replace("trigger", "caption")),
                    )
                    .replace(
                        "col {",
                        &format!("col {{ row @wire(headless::{wrapper}::Trigger);"),
                    ),
                1,
            );
            let unwired = source
                .replace(&format!("@wire(headless::{wrapper}::Trigger) "), "")
                .replace(
                    "col {",
                    &format!("col {{ row @wire(headless::{wrapper}::Trigger);"),
                );
            check_rule(rule, &unwired, 1);
            check_rule(rule, &source.replace(wrapper, "Toggle"), 1);
        }
        check_rule(
            rule,
            &format!(
                "action choose()\nexport component App() wraps headless::{wrapper} {{ row @wire(headless::{wrapper}::Trigger) {{ on press => emit choose() }} }}"
            ),
            0,
        );
    }
    check_rule(
        rule,
        "action choose()\nexport component App() { button { on press => emit choose() } }",
        1,
    );
    check_rule(
        rule,
        "action choose()\nexport component App() { button { on click => emit choose() } }",
        0,
    );
    check_rule(
        rule,
        "action choose()\nexport component App() wraps headless::Button { button { on press => emit choose() } }",
        0,
    );
    check_rule(
        rule,
        "action choose()\nexport component App() wraps headless::Button { col { row { on press => emit choose() } } }",
        1,
    );
}

#[test]
fn live_regions_resolve_role_and_label_aliases() {
    let rule = "live_region_label_masks_body";
    for role in ["role", "a11y_role"] {
        for label in ["a11y_label", "aria_label"] {
            let source = format!(
                r#"export component App() {{ row({role}: .status, {label}: "Upload") {{ text("Uploading"); text("50%") }} }}"#
            );
            check_rule(rule, &source, 1);
            check_rule(rule, &source.replace(".status", ".menu"), 0);
            check_rule(rule, &source.replace("; text(\"50%\")", ""), 0);
        }
    }
}

#[test]
fn live_regions_check_nested_copy_and_body_slots_but_not_alternatives() {
    let rule = "live_region_label_masks_body";
    for property in [
        "role: .alert",
        "role: .status",
        "aria_live: .polite",
        "a11y_live: .assertive",
        "role: match urgent { true => .alert, _ => .status }",
    ] {
        let source = format!(
            r#"export component App(urgent: Bool) {{ row({property}, a11y_label: "Title") {{ col {{ text("Title"); if urgent {{ text("Details") }} }} }} }}"#
        );
        check_rule(rule, &source, 1);
        check_rule(
            rule,
            &source.replace("if urgent { text(\"Details\") }", "slot body"),
            1,
        );
        check_rule(
            rule,
            &source.replace("if urgent { text(\"Details\") }", "slot actions"),
            0,
        );
        check_rule(rule, &source.replace(", a11y_label: \"Title\"", ""), 0);
    }
    check_rule(
        rule,
        r#"
export component App(urgent: Bool) {
    col {
        row(a11y_label: "Ordinary") { text("Title"); text("Message") }
        row(role: .status, a11y_label: "Notice") {
            if urgent { text("Alert") } else { text("Message") }
            text("!", a11y: .decorative)
        }
    }
}
"#,
        0,
    );
}

#[test]
fn state_border_changes_compare_with_resting_width() {
    let rule = "state_border_width_shift";
    for state in [
        "hover",
        "pressed",
        "disabled",
        "focused",
        "selected",
        "checked",
        "focus_visible",
        "open",
        "active",
        "invalid",
        "indeterminate",
        "dragging",
        "drop_target",
        "readonly",
        "rtl",
        "checked && .focus_visible",
    ] {
        let source = format!(
            "skin Base {{ border: {{ width: 1px, color: #000 }} }}\nexport component App() {{ row(skin: Base) {{ when .{state} {{ border_width: 2px }} }} }}"
        );
        check_rule(rule, &source, 1);
        check_rule(rule, &source.replace("2px", "1px"), 0);
        check_rule(
            rule,
            &source.replace("border_width: 2px", "border_color: #fff"),
            0,
        );
    }
    for structural in ["first_item", "last_item", "reduced_motion"] {
        let source = format!(
            "skin Base {{ border: {{ width: 0px, color: #000 }} }}\nexport component App() {{ row(skin: Base) {{ when .{structural} {{ border_start_width: 1px }} }} }}"
        );
        check_rule(rule, &source, 0);
    }
    let compound = r#"
skin Base { border_width: 1px }
export component App(chosen: Bool) {
    row(skin: Base) {
        when chosen { border_width: 2px }
        when chosen && .checked { border_width: 2px }
    }
}
"#;
    check_rule(rule, compound, 0);
    check_rule(rule, &compound.replace("chosen &&", "!chosen &&"), 1);
    check_rule(
        rule,
        r#"
skin Base { border_width: 1px }
skin Nav(contrast: Bool) {
    ...Base
    when .disabled { border_width: contrast ? 1px : 0px }
}
export component App(contrast: Bool) {
    col {
        frame(skin: Nav(contrast: contrast))
        row { when .hover { border: { width: 2dp, color: #fff } } }
        frame { when .focused { when contrast { border_top_width: 1dp } } }
        row { when contrast { border_width: 1px } }
        row { when .pressed { border_width: 0px } }
        row(border_x_width: 1px) { when .hover { border_start_width: 1px } }
        row(border_y_width: 2px) { when .pressed { border_top_width: 2px } }
    }
}
"#,
        3,
    );
}

#[test]
fn blocked_pointer_hits_preserve_keyboard_pressed_feedback_only_on_the_trigger() {
    let rule = "dead_hit_none_pseudo";
    let source = r#"
export component App() wraps headless::Button {
    col(hit: .none) {
        row &target @wire(headless::Button::Trigger) as part trigger { when .pressed { bg: #abc } }
        frame @visual_from(&target, .pressed) { when .pressed { bg: #abc } }
    }
}
"#;
    check_rule(rule, source, 0);
    check_rule(rule, &source.replace(".pressed", ".hover"), 2);
    check_rule(
        rule,
        &source.replace(
            "@wire(headless::Button::Trigger) as part trigger",
            "as part caption",
        ),
        2,
    );
    for target in [
        "button",
        "row(focusable: true, role: .button)",
        "checkbox(value: true)",
    ] {
        check_rule(
            rule,
            &format!(
                "export component App() {{ col(hit: .none) {{ {target} {{ when .pressed {{ bg: #abc }} {} }} }} }}",
                if target.starts_with("checkbox") {
                    "row @wire(headless::Checkbox::Trigger)"
                } else {
                    ""
                }
            ),
            0,
        );
    }
    check_rule(
        rule,
        "export component App() { col(hit: .none) { frame(role: .button) { when .pressed { bg: #abc } } } }",
        1,
    );
    check_rule(
        rule,
        "export component App() { col(hit: .none) { row { when .pressed { bg: #abc } } } }",
        1,
    );
}

#[test]
fn blocked_pointer_feedback_follows_ancestors_and_visual_source_per_state() {
    let rule = "dead_hit_none_pseudo";
    let source = r#"
skin Feedback { when .hover { bg: #abc } }
skin Passive { hit: .none }
export component App(show: Bool) {
    col {
        row &host(skin: Feedback)
        col(skin: Passive) {
            if show {
                row &blocked(skin: Feedback) {
                    when .pressed { bg: #fff }
                    when .hover || .disabled { color: #000 }
                }
            }
            row(skin: Feedback) @visual_from(&host, .hover)
            row @visual_from(&host, .hover) { when .pressed { bg: #123 } }
        }
        row(skin: Feedback) @visual_from(&blocked, .hover)
        frame { row(skin: Feedback) }
    }
}
"#;
    check_rule(rule, source, 4);
    check_rule(rule, &source.replace("hit: .none", "hit: .passthrough"), 0);
    check_rule(
        rule,
        "export component App() { row(hit: .none) { row { when !.hover { bg: #123 } } } }",
        0,
    );
}

#[test]
fn desynced_bg_color_transition_flags_atomic_fg_against_lagging_bg() {
    let rule = "desynced_bg_color_transition";
    // Defaults to warn and upgrades to error under deny / group a11y.
    let tab_like = r#"
skin TabSkin {
    color: #1f1f1f
    @transition(prop: .bg, duration: 80ms, curve: .ease_out)
    when .selected {
        bg: #242424
        color: #ffffff
    }
}
export component App() { row(skin: TabSkin) }
"#;
    assert_output_lint_count(tab_like, &check(tab_like, ""), rule, 1);
    assert_eq!(lint(&check(tab_like, ""), rule), Some(Severity::Warning));
    assert_eq!(
        lint(&check(tab_like, "a11y = 'deny'"), rule),
        Some(Severity::Error)
    );
    assert_eq!(
        lint(&check(tab_like, &format!("{rule} = 'allow'")), rule),
        None
    );

    // Positive: TabSkin / SegmentSkin / ButtonSurfaceSkin / CalendarDaySkin / nested / split / attached.
    for failing in [
        // Leaving a `when` block that only overrides `.bg` to `0ms` inside `when` still lags on exit.
        r#"
skin SegmentSkin {
    color: #1f1f1f
    @transition(prop: .bg, duration: 80ms, curve: .ease_out)
    when .checked {
        bg: #242424
        color: #ffffff
        @transition(prop: .bg, duration: 0ms, curve: .linear)
    }
}
export component App() { row(skin: SegmentSkin) }
"#,
        // Public parametric skin (ButtonSurfaceSkin shape), even if locally called with one static variant.
        r#"
export enum Variant { Solid, Outline }
export skin ButtonSurfaceSkin(variant: Variant = .Solid) {
    bg: #ffffff
    color: #1f1f1f
    @transition(prop: .bg, duration: 80ms, curve: .ease_out)
    when variant == .Solid {
        bg: #242424
        color: #ffffff
    }
}
export component App() { row(skin: ButtonSurfaceSkin(variant: .Outline)) }
"#,
        // Skin with `.bg` transition composed with inline `when` changing both `bg` and `color` (CalendarDaySkin shape).
        r#"
skin DaySkin {
    color: #1f1f1f
    @transition(prop: .bg, duration: 80ms, curve: .ease_out)
    when .hover { bg: #eeeeee }
}
export component App(solid: Bool) {
    frame(skin: DaySkin) {
        when solid && !.disabled {
            bg: #2563eb
            color: #ffffff
        }
    }
}
"#,
        // Header-attached `@transition` on a node with simultaneous `bg` and `color` change.
        r#"
export component App() {
    row(bg: #ffffff, color: #111111) @transition(prop: .bg, duration: 0.08s, curve: .ease_out) {
        when .selected { bg: #111111; color: #ffffff }
    }
}
"#,
        // Split equivalent `when` blocks.
        r#"
skin Split {
    color: #111111
    @transition(prop: .bg, duration: 80ms, curve: .ease_out)
    when .selected { bg: #111111 }
    when .selected { color: #ffffff }
}
export component App() { row(skin: Split) }
"#,
        // Nested `when` blocks.
        r#"
skin Nested {
    color: #111111
    @transition(prop: .bg, duration: 80ms, curve: .ease_out)
    when .disabled {
        color: #555555
        when .checked { bg: #222222 }
    }
}
export component App() { row(skin: Nested) }
"#,
    ] {
        check_rule(rule, failing, 1);
    }

    // Negative: `0ms`, no `.bg` transition, unconditional `0ms` override, `bg`-only hover,
    // independent `when .disabled { color }` alongside `when .selected { bg }`, decorative layer,
    // or non-bg transition.
    for passing in [
        r#"
skin Instant {
    color: #111111
    @transition(prop: .bg, duration: 0ms, curve: .linear)
    when .selected { bg: #111111; color: #ffffff }
}
export component App() { row(skin: Instant) }
"#,
        r#"
skin NoTransition {
    color: #111111
    when .selected { bg: #111111; color: #ffffff }
    when .pressed { bg: #eeeeee; @transition(prop: .bg, duration: 0ms, curve: .linear) }
}
export component App() { row(skin: NoTransition) }
"#,
        // Inline unconditional `0ms` cancels inherited base non-zero `.bg` (DevToolsToggle shape).
        r#"
skin BaseBtn {
    bg: #222222
    color: #ffffff
    @transition(prop: .bg, duration: 90ms, curve: .ease_out)
    when .hover { bg: #333333 }
}
export component App() {
    row(skin: BaseBtn) {
        @transition(prop: .bg, duration: 0ms, curve: .linear)
        when .checked { bg: #112233; color: #88ccff }
    }
}
"#,
        // `bg`-only hover + separate `when .disabled { color }`.
        r#"
skin HoverOnly {
    bg: #ffffff
    color: #111111
    @transition(prop: .bg, duration: 80ms, curve: .ease_out)
    when .hover && !.disabled { bg: #eeeeee }
    when .selected { bg: #e0ecff }
    when .disabled { color: #666666 }
}
export component App() { row(skin: HoverOnly) }
"#,
        // Decorative layer.
        r#"
export component App() {
    frame(a11y: .decorative) @transition(prop: .bg, duration: 80ms, curve: .ease_out) {
        when .selected { bg: #111111; color: #ffffff }
    }
}
"#,
        // Non-`.bg` transition only.
        r#"
skin BorderOnly {
    color: #111111
    @transition(prop: .border_color, duration: 80ms, curve: .ease_out)
    when .selected { bg: #111111; color: #ffffff }
}
export component App() { row(skin: BorderOnly) }
"#,
        // P1-2 negative: ternary flips only `bg`, not `color`.
        r#"
export component App(active: Bool) {
    row(bg: active ? #222222 : #111111, color: #ffffff) @transition(prop: .bg, duration: 80ms, curve: .ease_out)
}
"#,
        // P1-2 negative: `match` flips only `bg` (and `color` is identical across arms).
        r#"
export enum Mode { A, B }
export component App(mode: Mode) {
    row(
        bg: match mode { .A => #222222, .B => #111111 },
        color: match mode { .A => #ffffff, .B => #ffffff },
    ) @transition(prop: .bg, duration: 80ms, curve: .ease_out)
}
"#,
        // P1-2 negative: `skin: active ? On : Off` with `bg`-only flip or `0ms` transition.
        r#"
skin On { bg: #222222; @transition(prop: .bg, duration: 80ms, curve: .ease_out) }
skin Off { bg: #111111 }
export component App(active: Bool) { row(skin: active ? On : Off, color: #ffffff) }
"#,
        r#"
skin On { bg: #ffffff; color: #000000; @transition(prop: .bg, duration: 0ms, curve: .linear) }
skin Off { bg: #000000; color: #ffffff }
export component App(active: Bool) { row(skin: active ? On : Off) }
"#,
        // Mutually exclusive guards across a forwarded skin parameter.
        r#"
export skin Base(armed: Bool) {
    @transition(prop: .bg, duration: 80ms, curve: .ease_out)
    when !armed { bg: #000000 }
}
export skin Outer(active: Bool) {
    bg: #ffffff
    color: #111111
    ...Base(armed: active)
    when active { color: #ffffff }
}
export component App(active: Bool) { row(skin: Outer(active: active)) }
"#,
        // P2-2 negative: ternary with both branches `0ms` is provably zero.
        r#"
export component App(fast: Bool) {
    row(bg: #ffffff, color: #111111) @transition(prop: .bg, duration: fast ? 0ms : 0ms, curve: .linear) {
        when .selected { bg: #000000; color: #ffffff }
    }
}
"#,
        // P2-3 negative: inline overrides skin's conditional `color` back to resting base `color`.
        r#"
skin Base {
    bg: #ffffff
    color: #111111
    @transition(prop: .bg, duration: 80ms, curve: .ease_out)
    when .hover { bg: #eeeeee; color: #ffffff }
}
export component App() {
    row(skin: Base) {
        when .hover { color: #111111 }
    }
}
"#,
    ] {
        check_rule(rule, passing, 0);
    }

    // P1-2, P2-1, P2-2, P2-3 additional positive cases.
    for extra_failing in [
        // P1-2: ternary `?:` flips `bg` and `color` together.
        r#"
export component App(active: Bool) {
    row(
        bg: active ? #ffffff : #000000,
        color: active ? #000000 : #ffffff,
    ) @transition(prop: .bg, duration: 80ms, curve: .ease_out)
}
"#,
        // P1-2: `match` flips `bg` and `color` together (including reversed arm order).
        r#"
export enum Mode { A, B }
export component App(mode: Mode) {
    row(
        bg: match mode { .A => #ffffff, .B => #000000 },
        color: match mode { .B => #ffffff, .A => #000000 },
    ) @transition(prop: .bg, duration: 80ms, curve: .ease_out)
}
"#,
        // P1-2: `skin: active ? On : Off` where `.bg` transition lives on `On`.
        r#"
skin On { bg: #ffffff; color: #000000; @transition(prop: .bg, duration: 80ms, curve: .ease_out) }
skin Off { bg: #000000; color: #ffffff }
export component App(active: Bool) { row(skin: active ? On : Off) }
"#,
        // P1-2: `skin: active ? On : Off` where `.bg` transition lives on the host node.
        r#"
skin On { bg: #ffffff; color: #000000 }
skin Off { bg: #000000; color: #ffffff }
export component App(active: Bool) {
    row(skin: active ? On : Off) @transition(prop: .bg, duration: 80ms, curve: .ease_out)
}
"#,
        // P2-1: overlapping distinct guards sharing `.hover` (skin `.hover && !.disabled` + inline `.hover`).
        r#"
skin HoverBg {
    bg: #ffffff
    color: #111111
    @transition(prop: .bg, duration: 80ms, curve: .ease_out)
    when .hover && !.disabled { bg: #000000 }
}
export component App() {
    row(skin: HoverBg) {
        when .hover { color: #ffffff }
    }
}
"#,
        // P2-1: parametric skin spread aliasing `...Base(armed: active)`.
        r#"
export skin Base(armed: Bool) {
    @transition(prop: .bg, duration: 80ms, curve: .ease_out)
    when armed { bg: #000000 }
}
export skin Outer(active: Bool) {
    bg: #ffffff
    color: #111111
    ...Base(armed: active)
    when active { color: #ffffff }
}
export component App(active: Bool) { row(skin: Outer(active: active)) }
"#,
        // P2-2: parameter duration (`Unknown`) is treated as potentially non-zero.
        r#"
export component App(dur: Duration) {
    row(bg: #ffffff, color: #111111) @transition(prop: .bg, duration: dur, curve: .ease_out) {
        when .selected { bg: #000000; color: #ffffff }
    }
}
"#,
        // P2-2: ternary duration `animate ? 80ms : 0ms` is potentially non-zero.
        r#"
export component App(animate: Bool) {
    row(bg: #ffffff, color: #111111) @transition(prop: .bg, duration: animate ? 80ms : 0ms, curve: .ease_out) {
        when .selected { bg: #000000; color: #ffffff }
    }
}
"#,
        // P2-2: later `Unknown` duration override does NOT mask an earlier `80ms` transition.
        r#"
skin Base {
    bg: #ffffff
    color: #111111
    @transition(prop: .bg, duration: 80ms, curve: .ease_out)
}
export component App(dur: Duration) {
    row(skin: Base) {
        @transition(prop: .bg, duration: dur, curve: .linear)
        when .selected { bg: #000000; color: #ffffff }
    }
}
"#,
        // P2-3: simultaneous `.color` transition does NOT silence the lint (mid-air luminance crossing).
        r#"
skin BothAnimated {
    bg: #ffffff
    color: #000000
    @transition(prop: .bg, duration: 80ms, curve: .ease_out)
    @transition(prop: .color, duration: 80ms, curve: .ease_out)
    when .selected { bg: #000000; color: #ffffff }
}
export component App() { row(skin: BothAnimated) }
"#,
    ] {
        check_rule(rule, extra_failing, 1);
    }
}

#[test]
fn implicit_icon_color_flags_omitted_color_on_icon_component() {
    let rule = "implicit_icon_color";
    let missing = r#"
export component Icon(size: Length = 16dp, color: Color? = #757575) {
    frame(w: size, h: size)
}
export component App() {
    Icon(size: 14dp)
}
"#;
    assert_output_lint_count(missing, &check(missing, ""), rule, 1);
    assert_eq!(lint(&check(missing, ""), rule), Some(Severity::Warning));
    assert_eq!(
        lint(&check(missing, "a11y = 'deny'"), rule),
        Some(Severity::Error)
    );
    assert_eq!(
        lint(&check(missing, &format!("{rule} = 'allow'")), rule),
        None
    );

    // Passing color explicitly (token/literal or null), a null-default Icon,
    // an unrelated component, or the lowercase `icon(...)` primitive all pass cleanly.
    for passing in [
        r#"
export component Icon(size: Length = 16dp, color: Color? = #757575) {
    frame(w: size, h: size)
}
export component App() {
    col {
        Icon(size: 14dp, color: #ffffff)
        Icon(size: 14dp, color: null)
    }
}
"#,
        r#"
export component Icon(size: Length = 16dp, color: Color? = null) {
    frame(w: size, h: size)
}
export component App() { Icon(size: 14dp) }
"#,
        r#"
export component Icon(size: Length = 16dp) {
    frame(w: size, h: size)
}
export component App() { Icon(size: 14dp) }
"#,
        r#"
export component Badge(size: Length = 16dp, color: Color? = #757575) {
    frame(w: size, h: size)
}
export component App() { Badge(size: 14dp) }
"#,
        r#"
export component App() {
    icon(path: "M 0 0 L 1 1", view_box: (0.0, 0.0, 24.0, 24.0), size: 16dp)
}
"#,
    ] {
        check_rule(rule, passing, 0);
    }

    // Qualified namespace import and aliased import of `@fret_ui/icons::Icon` are also flagged.
    let mut fs = fret_compiler::MemoryPackageFs::new();
    fs.insert_text(
        "icons/fret.toml",
        "[package]\nname = '@fret_ui/icons'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/index.fret'\n",
    );
    fs.insert_text(
        "icons/src/index.fret",
        "@fret(1)\nexport tokens Icons { default_color: Color = #757575 }\nexport component Icon(size: Length = 16dp, color: Color? = $Icons.default_color) { frame(w: size, h: size) }\n",
    );
    fs.insert_text(
        "ui/fret.toml",
        "[package]\nname = 'ui'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[dependencies]\n'@fret_ui/icons' = { path = '../icons' }\n",
    );
    fs.insert_text(
        "ui/src/main.fret",
        "@fret(1)\nimport { Icon as Glyph } from \"@fret_ui/icons\"\nimport \"@fret_ui/icons\" as icons\nexport component App() {\n    col {\n        Glyph(size: 14dp)\n        icons::Icon(size: 14dp)\n        icons::Icon(size: 14dp, color: null)\n    }\n}\n",
    );
    let output =
        fret_compiler::compile_package(&fs, "ui", None, &fret_compiler::CompileOptions::default());
    assert_output_lint_count("cross-package Icon", &output, rule, 2);
}

#[test]
fn border_start_text_clearance_flags_zero_padding_floor_and_allows_positive_clearance() {
    let rule = "border_start_text_clearance";
    let failing = r#"
export component App(label_indent: Length = 0dp, overridden: Bool = true) {
    col {
        row(
            pad_start: label_indent,
            border_start_width: 2px,
            border_start_color: overridden ? #3b82f6 : #0000,
        ) {
            slot label {
                text("Exposure")
            }
        }
        row(border_start: { width: 2px, color: #3b82f6 }) {
            text("Flush")
        }
        row(direction: .rtl, border_right_width: 2px, border_right_color: #3b82f6, pad: { left: 8dp }) {
            text("RTL flush")
        }
        row(border_x_width: 2px, border_color: #3b82f6, pad: { y: 8dp }) {
            text("Vertical pad only")
        }
        row(border_start: { width: 2px, color: #3b82f6 }) {
            text("Decorative still painted", a11y: .decorative)
        }
    }
}
"#;
    let out = check(failing, "");
    let full = format!("@fret(1)\n{failing}");
    let span_text = |d: &fret_compiler::CompilerDiagnostic| -> &str {
        let (s, e) = d.span.expect("expected diagnostic span");
        &full[s as usize..e as usize]
    };
    let diags: Vec<_> = out.diagnostics.iter().filter(|d| d.code == rule).collect();
    assert_eq!(diags.len(), 5, "unexpected diagnostics: {diags:#?}");
    assert!(span_text(diags[0]).contains("\"Exposure\""));
    assert!(span_text(diags[1]).contains("\"Flush\""));
    assert!(span_text(diags[2]).contains("\"RTL flush\""));
    assert!(span_text(diags[3]).contains("\"Vertical pad only\""));
    assert!(span_text(diags[4]).contains("\"Decorative still painted\""));
    for d in &diags {
        assert!(d.message.contains("inline-start border"));
    }
    assert_eq!(lint(&out, rule), Some(Severity::Warning));
    assert_eq!(
        lint(&check(failing, "a11y = 'deny'"), rule),
        Some(Severity::Error)
    );
    assert_eq!(
        lint(&check(failing, &format!("{rule} = 'allow'")), rule),
        None
    );

    let passing = r#"
skin Centered { align_x: .center }
skin EndAligned { align_x: .end }
skin Bordered { border: { width: 1px, color: #555 } }
export component App(label_indent: Length = 0dp, overridden: Bool = true, dyn_pad: Length) {
    col {
        row(
            pad_start: label_indent + 8dp,
            border_start_width: 2px,
            border_start_color: overridden ? #3b82f6 : #0000,
        ) {
            slot label {
                text("Exposure")
            }
        }
        row(skin: Centered, border_width: 1px, border_color: #555) {
            text("Centered")
        }
        row(skin: EndAligned, border_width: 1px, border_color: #555) {
            text("End aligned")
        }
        row(border_start: { width: 2px, color: #3b82f6 }) {
            let start_pad = 6dp
            text("Indented child", pad_start: start_pad)
        }
        row(border_start: { width: 2px, color: #3b82f6 }) {
            text("Child margin inset", margin: { start: 8dp })
        }
        row(skin: Bordered, border_start_width: 0dp) {
            text("Start border overridden to 0dp")
        }
        row(border_start_width: 2px) {
            text("Default transparent border color")
        }
        row(border_start_width: 2px, border_start_color: .transparent) {
            text("Explicit dot transparent border color")
        }
        row(border_start: { width: 2px, color: #0000 }) {
            text("Hex zero-alpha border color")
        }
        row(direction: .rtl, border_right_width: 2px, border_right_color: #3b82f6, pad: { right: 8dp }) {
            text("RTL properly padded")
        }
        row(border_start: { width: 2px, color: #3b82f6 }, pad_start: dyn_pad) {
            text("Unknown dynamic pad not coerced to zero")
        }
        row(border_start: { width: 2px, color: #3b82f6 }) {
            frame(w: 12dp, h: 12dp, bg: #888)
            text("Pushed away by leading sibling")
        }
    }
}
"#;
    check_rule(rule, passing, 0);
}

#[test]
fn resize_handle_discoverability_flags_narrow_zero_or_invisible_handles() {
    let rule = "resize_handle_discoverability";
    let failing = r#"
tokens T { color { clear: Color = #00000000 } }
skin ParamHandle(thickness: Length = 12dp) {
    w: thickness
    h: 100%
    bg: #666
    cursor: .col_resize
}
export component App(enabled: Bool = true, compact: Bool = false) {
    col {
        frame &div(w: 8dp, h: 100%, bg: #0000, cursor: .col_resize) {
            frame(w: 2dp, h: 16dp, bg: #0000) @visual_from(&div, .hover) {
                when .hover { bg: #888 }
            }
        }
        frame(w: 0dp, h: 40dp, hit_slop: 10dp, bg: #555, cursor: .col_resize)
        frame(w: 12dp, h: 0dp, bg: #555, cursor: .col_resize)
        frame(w: 8dp, h: 100%, bg: #555, cursor: enabled ? .col_resize : .default)
        frame(w: 8dp, h: 100%, bg: #555, cursor: .col_resize) {
            when .disabled { cursor: .auto }
        }
        frame(w: compact ? 4dp : 12dp, h: 100%, bg: #555, cursor: .col_resize)
        frame(w: clamp(2dp, .fit, 8dp), h: 100%, bg: #555, cursor: .col_resize)
        frame(skin: ParamHandle(thickness: 4dp))
        frame(w: 12dp, h: 12dp, bg: $T.color.clear, cursor: .grab) {
            frame(w: 6dp, h: 6dp, bg: #888, opacity: 0.0)
        }
        frame(w: 12dp, h: 40dp, bg: #888, opacity: 0.0, cursor: .col_resize)
    }
}
"#;
    let out = check(failing, "");
    let full = format!("@fret(1)\n{failing}");
    let span_text = |d: &fret_compiler::CompilerDiagnostic| -> &str {
        let (s, e) = d.span.expect("expected diagnostic span");
        &full[s as usize..e as usize]
    };
    let diags: Vec<_> = out.diagnostics.iter().filter(|d| d.code == rule).collect();
    assert_eq!(diags.len(), 11, "unexpected diagnostics: {diags:#?}");
    assert!(
        diags
            .iter()
            .any(|d| span_text(d).contains("&div") && d.message.contains("< 10dp"))
    );
    assert!(
        diags
            .iter()
            .any(|d| span_text(d).contains("&div") && d.message.contains("invisible at rest"))
    );
    assert!(
        diags
            .iter()
            .any(|d| span_text(d).contains("w: 0dp") && d.message.contains("0dp"))
    );
    assert!(
        diags
            .iter()
            .any(|d| span_text(d).contains("h: 0dp") && d.message.contains("0dp"))
    );
    assert!(diags.iter().any(
        |d| span_text(d).contains("enabled ? .col_resize : .default")
            && d.message.contains("< 10dp")
    ));
    assert!(diags.iter().any(
        |d| span_text(d).contains("when .disabled { cursor: .auto }")
            && d.message.contains("< 10dp")
    ));
    assert!(
        diags
            .iter()
            .any(|d| span_text(d).contains("compact ? 4dp : 12dp") && d.message.contains("< 10dp"))
    );
    assert!(diags.iter().any(|d| span_text(d).contains("clamp(2dp, .fit, 8dp)") && d.message.contains("< 10dp")));
    assert!(
        diags
            .iter()
            .any(|d| span_text(d).contains("ParamHandle(thickness: 4dp)")
                && d.message.contains("< 10dp"))
    );
    assert!(diags.iter().any(
        |d| span_text(d).contains("$T.color.clear") && d.message.contains("invisible at rest")
    ));
    assert!(diags.iter().any(|d| {
        span_text(d).contains("bg: #888, opacity: 0.0, cursor: .col_resize")
            && d.message.contains("invisible at rest")
    }));
    assert_eq!(lint(&out, rule), Some(Severity::Warning));
    assert_eq!(
        lint(&check(failing, "a11y = 'deny'"), rule),
        Some(Severity::Error)
    );
    assert_eq!(
        lint(&check(failing, &format!("{rule} = 'allow'")), rule),
        None
    );

    let passing = r#"
export component App(vertical: Bool = false, open: Bool = false, quiet_handle: Bool = false, dyn_slop: Length) {
    col {
        frame &div(w: 12dp, h: 100%, bg: #0000, cursor: .col_resize) {
            frame(w: 1px, h: 18dp, bg: #666) @visual_from(&div, .hover, .pressed) {
                when .hover { w: 2dp; bg: #aaa }
                when .pressed { w: 2dp; bg: #fff }
            }
        }
        frame(w: 4dp, h: 100%, hit_slop: { start: 3dp, end: 3dp }, bg: #555, cursor: .col_resize)
        frame(w: 1px, h: 100%, hit_slop: dyn_slop, bg: #555, cursor: .col_resize)
        frame(
            w: vertical ? 100% : 12dp,
            h: vertical ? 12dp : 100%,
            bg: #555,
            cursor: vertical ? .row_resize : .col_resize,
        )
        frame(w: 5dp, h: 10dp, hit_slop: 3dp, bg: #f59e0b, cursor: .grab)
        frame(w: 100%, h: 1px, display: open ? .auto : .none, hit_slop: 5dp, bg: #666, cursor: .row_resize)
        frame(w: 12dp, h: 100%, bg: #666, cursor: .col_resize) {
            when quiet_handle { opacity: 0.0 }
        }
        row(w: 16dp, h: 16dp, bg: .transparent, cursor: .grab) {
            text("⋮", color: #888)
        }
        row(w: 16dp, h: 16dp, bg: .transparent, cursor: .grab) {
            GripGlyph()
        }
    }
}
component GripGlyph() { frame(w: 6dp, h: 12dp, bg: #888) }
"#;
    check_rule(rule, passing, 0);
}

#[test]
fn dynamic_boolean_match_partitions_spread_styles() {
    let source = r#"
skin Base {border: {width:1px,color:#000}}
skin Outer(active:Bool) {
    match active { true=>{...Base},false=>{...Base} }
    when .selected {border_color:#fff}
}
export component Main(active:Bool){row(skin:Outer(active:active))}
"#;
    let rule = "border_color_without_border_width";
    check_rule(rule, source, 0);
    check_rule(rule, &source.replace("...Base", "opacity:0.5"), 1);
}
