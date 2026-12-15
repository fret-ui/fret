use super::{Severity, assert_output_lint_count, check, lint};

fn check_rule(rule: &str, source: &str, count: usize) {
    let output = check(source, &format!("{rule} = 'warn'"));
    assert_output_lint_count(source, &output, rule, count);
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
        "unbounded_popup_width='deny'\npressed_shadowed_by_selection='deny'\nunprojected_control_pseudo='deny'",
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
        row(w: 120dp) as part trigger
        frame(w: clamp(184dp, 94%, 288dp)) as export part content: Skin<Paint>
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
fn pressed_background_tracks_order_guards_and_skin_spreads() {
    let rule = "pressed_shadowed_by_state";
    for (later, count) in [
        ("when .open { bg: #000 }", 1),
        ("when .hover && !.disabled { bg: #000 }", 1),
        ("when chosen { bg: #000 }", 1),
        ("when chosen && !.pressed { bg: #000 }", 0),
        (
            "when chosen { bg: #000 } when chosen && .pressed { bg: #aaa }",
            0,
        ),
        (
            "when chosen { bg: #000 } when chosen && .pressed { color: #aaa }",
            1,
        ),
        ("when .disabled { bg: #000 }", 0),
        ("when .hover { bg: #fff }", 0),
        ("when chosen { color: #000 }", 0),
    ] {
        let press = "when .pressed && !.disabled { bg: #fff }";
        for source in [
            format!("export component App(chosen: Bool) {{ row {{ {press} {later} }} }}"),
            format!(
                "skin Base {{ {press} }}\nexport component App(chosen: Bool) {{ row(skin: Base) {{ {later} }} }}"
            ),
            format!(
                "skin Base {{ {press} }}\nskin Option(chosen: Bool) {{ ...Base\n {later} }}\nexport component App(flag: Bool) {{ row(skin: Option(chosen: flag)) }}"
            ),
        ] {
            check_rule(rule, &source, count);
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
        check_rule(
            rule,
            &format!(
                "action choose()\nexport component App() wraps headless::{wrapper} {{ row {{ on press => emit choose() }} }}"
            ),
            0,
        );
    }
    check_rule(
        rule,
        "action choose()\nexport component App() { button { on press => emit choose() } }",
        0,
    );
    check_rule(
        rule,
        "action choose()\nexport component App() wraps headless::Button { col { row { on press => emit choose() } } }",
        1,
    );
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
    for state in ["hover", "pressed", "disabled", "focused", "selected"] {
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
