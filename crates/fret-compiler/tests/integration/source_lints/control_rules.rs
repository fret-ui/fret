use super::*;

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
export component App(value: String, label: String, inout accepted: String = state("")) {{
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
fn slot_wire_projects_only_the_declared_controller_role() {
    let template = r#"
component Area() wraps headless::ScrollArea {
    col {
        slot viewport(wire: headless::ScrollArea::Viewport) {
            scroll_view WIRE { when .STATE { opacity: 0.8 } }
        }
    }
}
component Relay() {
    Area() { fill viewport => slot outer }
}
export component App() {
    PARENT {
        AREA() { fill SLOT { scroll_view WIRE { when .STATE { opacity: 0.8 } } } }
    }
}
"#;
    for (area, slot, parent) in [
        ("Area", "viewport", "col"),
        ("Relay", "outer", "col"),
        ("Relay", "outer", "button"),
    ] {
        let source = template
            .replace("AREA", area)
            .replace("SLOT", slot)
            .replace("PARENT", parent);
        for (state, count) in [("focus_visible", 0), ("active", 0), ("checked", 2)] {
            let rule = "unprojected_control_pseudo";
            let diagnostics = |wire: &str| {
                let source = source.replace("STATE", state).replace("WIRE", wire);
                let output = check(&source, "");
                assert_output_lint_count(&source, &output, rule, count);
                output
                    .diagnostics
                    .into_iter()
                    .filter(|d| d.code == rule)
                    .map(|d| d.message)
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                diagnostics(""),
                diagnostics("@wire(headless::ScrollArea::Viewport)")
            );
        }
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
        (
            r#"checkbox(value: true, skin: Checked) { row @wire(headless::Checkbox::Trigger) }"#,
            0,
        ),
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
            r#"checkbox(value: true) { box @wire(headless::Checkbox::Trigger) as part trigger; box(skin: Checked) @wire(headless::Checkbox::Indicator) as part indicator }"#,
            1,
        ),
        (
            r#"checkbox(value: true) { box &target(skin: Checked) @wire(headless::Checkbox::Trigger) as part trigger; box(skin: Checked) @wire(headless::Checkbox::Indicator) as part indicator @visual_from(&target, .checked) }"#,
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
        frame(skin: Checked) @wire(headless::Checkbox::Trigger) as part trigger
        box(skin: Checked) @wire(headless::Checkbox::Indicator) as part indicator
    }
}
"#,
        rule,
        1,
    );
    // Menu's `menu_sub_trigger` projects `.open` and `.invalid`, but NOT `.checked`.
    assert_lint_count(
        r#"
skin SubOpen {
    when .open { bg: #eee }
    when .invalid { bg: #fee }
}
export component App() wraps headless::Menu {
    col {
        row &sub(skin: SubOpen) @wire(headless::Menu::MenuSubTrigger) as export part menu_sub_trigger {
            text("More") @visual_from(&sub, .open) { when .open { color: #111 } }
        }
        col @wire(headless::Menu::Content) as export part content
    }
}
"#,
        rule,
        0,
    );
    assert_lint_count(
        r#"
skin Checked { when .checked { bg: #fff } }
export component App() wraps headless::Menu {
    col {
        row(skin: Checked) @wire(headless::Menu::MenuSubTrigger) as export part menu_sub_trigger
        col @wire(headless::Menu::Content) as export part content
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
    row(value: value) { Editor() @wire(headless::DragNumber::Input) as part input }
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
        text_input(skin: Mixed) @wire(headless::DragNumber::Input) as part input
        box(skin: Mixed) @wire(headless::DragNumber::Handle) as part handle
        button(skin: Mixed) @wire(headless::DragNumber::Decrease) as part decrease
        button(skin: Mixed) @wire(headless::DragNumber::Increase) as part increase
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
        text_input(skin: Invalid) @wire(headless::Field::Input) as part input
        box(skin: Invalid) @wire(headless::Field::Error) as part error
        text("dead_field_label", skin: Invalid) @wire(headless::Field::Label) as part label
    }
}
"#,
            &["dead_field_label"][..],
        ),
        (
            r#"
skin Active { when .active { bg: #fff } }
export component App(inout page: Int) wraps headless::Carousel {
    col(page <=> page) {
        box(skin: Active) @wire(headless::Carousel::Slide) as part slide
        button(skin: Active) @wire(headless::Carousel::Dot) as part dot
        button(skin: Active) @wire(headless::Carousel::Previous) as part previous
        button(skin: Active) @wire(headless::Carousel::Next) as part next
    }
}
"#,
            &["part previous", "part next"][..],
        ),
        (
            r#"
skin Invalid { when .invalid { bg: #fff } }
export component App(inout open: Bool = state(false)) wraps headless::AlertDialog {
    col &host(open <=>? open, skin: Invalid) @portal_host(space: .local, clip: .surface, modal: .surface) {
        button(skin: Invalid) @wire(headless::AlertDialog::Trigger) as part trigger
        col(skin: Invalid) @wire(headless::AlertDialog::Content) as part content @portal(to: &host) {
            button(skin: Invalid) @wire(headless::AlertDialog::SafeAction) as part safe_action
            button(skin: Invalid) @wire(headless::AlertDialog::Close) as part close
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
        fill body => slot content
        fill footer => slot footer }
}
component Transparent() { row(display: .contents) { slot } }
component Wrap(...root: Props<Layout>) { col(...root) { slot } }
component Forward(...root: Props<Layout>) {
    Wrap(...root) { fill => slot }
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
    Face() @wire(headless::Button::Trigger) as part trigger = face {
        fill inside => slot inside
        fill sibling => slot sibling }
}
component DefaultAction() { row { slot { button } } }
component ReplaceDefault() { DefaultAction() { text("Passive") } }
component Group() wraps headless::CheckboxGroup {
    col(value: [1u64]) { row(item_key: 1u64) @wire(headless::CheckboxGroup::Item) as part item }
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
            "button { radio_group(value: 1u64) { row(item_key: 1u64) @wire(headless::RadioGroup::Item) as part item } }",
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
        fill action => slot action
        fill other => slot other }
}
"#;
    for (content, count) in [
        ("base_button { row as part trigger; row(role: .link) }", 1),
        (
            "base_button { row @wire(headless::Button::Trigger) as part trigger; row(role: .link) }",
            0,
        ),
        (
            "base_button { row @wire(headless::Button::Trigger) as part trigger { row(role: .link) }; row(role: .link) }",
            1,
        ),
        (
            "base_button { base_button { row @wire(headless::Button::Trigger) as part trigger } }",
            1,
        ),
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
        row(item_key: 1u64) @wire(headless::{controller}::Item) as part item {{ slot content }}
        slot other
    }}
}}
"#
        );
        for (content, count) in [
            (
                format!(
                    "{tag}(value: {value}) {{ row(item_key: 1u64) @wire(headless::{controller}::Item) as part item {{ button }} }}"
                ),
                1,
            ),
            (
                format!(
                    "{tag}(value: {value}) {{ col {{ row(item_key: 1u64) @wire(headless::{controller}::Item) as part item; button }} }}"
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
            "clamp(0dp, 360dp, 100vw)) { on dismiss => emit self::close() }",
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

#[test]
fn boolean_pseudo_comparisons_retain_hover_feedback() {
    let rule = "hover_overrides_selection_state";
    for (predicate, expected) in [
        (".hover == .focused && .hover", true),
        (".hover != .focused && .hover", true),
        (".hover != .hover", false),
    ] {
        let source = format!(
            "export component App(){{frame {{when .selected {{bg:#fff}} when {predicate} {{bg:#000}}}}}}"
        );
        let output = check(&source, &format!("{rule} = 'warn'"));
        assert_eq!(
            output.diagnostics.iter().any(|d| d.code == rule),
            expected,
            "{source} {:?}",
            output.diagnostics
        );
    }
}

#[test]
fn boolean_alias_comparison_masks() {
    let rule = "hover_overrides_selection_state";
    for (decl, expected) in [
        ("let f:Bool=false;", false),
        ("let f:Bool=true;", true),
        ("let f:Bool=!f;", true),
    ] {
        let src = format!(
            "export component App(){{let f:Bool=false;frame {{{decl} when .selected {{bg:#fff}} when .hover == f && .hover {{bg:#000}}}}}}"
        );
        let out = check(&src, &format!("{rule} = 'warn'"));
        assert_eq!(
            out.diagnostics.iter().any(|d| d.code == rule),
            expected,
            "{src} {:?}",
            out.diagnostics
        );
    }
}
