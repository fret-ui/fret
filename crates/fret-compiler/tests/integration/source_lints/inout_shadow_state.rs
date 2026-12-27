use super::{Severity, check, expect_warnings, lint};

const RULE: &str = "W_REDUNDANT_INOUT_SHADOW_STATE";

const FORWARDED_FALLBACK: &str = r#"
component Child(inout active: Bool = state(false)) { row(visible: active) }
export component App(inout active: Bool = state(false)) {
    state current: Bool = active
    let selected = is_provided(active) ? active : current
    let fallback = active ?? current
    col(visible: selected) { Child(active <=>? active) }
}
"#;

const GUARDED_WRITE: &str = "if controlled {
                    emit write_intent(active, next)
                } else {
                    set current = next
                }";

const HANDLER_FALLBACK: &str = r#"
component ToggleAction() wraps headless::Button {
    event change(next: Bool)
    row { on press => emit self::change(true) }
}
export component App(inout active: Bool = state(false)) {
    state current: Bool = false
    let controlled = is_provided(active)
    let selected = !controlled ? current : active
    col(visible: selected) {
        ToggleAction() {
            on change(next) => {
                if controlled {
                    emit write_intent(active, next)
                } else {
                    set current = next
                }
            }
        }
    }
}
"#;

#[test]
fn diagnoses_forwarding_fallback_and_guarded_or_paired_updates() {
    expect_warnings(FORWARDED_FALLBACK, RULE, 1);
    expect_warnings(HANDLER_FALLBACK, RULE, 1);
    let update = HANDLER_FALLBACK.replace("set current = next", "set current = !current");
    expect_warnings(&update, RULE, 1);
    let paired = HANDLER_FALLBACK.replace(
        GUARDED_WRITE,
        "set current = next\n                emit write_intent(active, next)",
    );
    expect_warnings(&paired, RULE, 1);
    let write_only = paired
        .replace("    let controlled = is_provided(active)\n", "")
        .replace("    let selected = !controlled ? current : active\n", "")
        .replace("col(visible: selected)", "col()");
    expect_warnings(&write_only, RULE, 1);
}

#[test]
fn diagnoses_the_state_declaration_and_respects_lint_levels() {
    let output = check(FORWARDED_FALLBACK, "");
    let diagnostic = output
        .diagnostics
        .iter()
        .find(|diag| diag.code == RULE)
        .unwrap();
    let (start, end) = diagnostic.span.unwrap();
    let source = format!("@fret(1)\n{FORWARDED_FALLBACK}");
    assert_eq!(
        source[start as usize..end as usize].trim(),
        "state current: Bool = active"
    );
    assert!(diagnostic.message.contains("inout 'active'"));

    let allow = check(FORWARDED_FALLBACK, &format!("{RULE} = 'allow'"));
    assert_eq!(lint(&allow, RULE), None);
    assert!(allow.fretb.is_some(), "{:#?}", allow.diagnostics);
    let deny = check(FORWARDED_FALLBACK, &format!("{RULE} = 'deny'"));
    assert_eq!(lint(&deny, RULE), Some(Severity::Error));
    assert!(deny.fretb.is_none());
}

#[test]
fn leaves_independent_state_and_different_fallbacks_alone() {
    let same_type_and_initializer = r#"
export component App(inout active: Bool = state(false)) {
    state local_active: Bool = false
    row(visible: active || local_active)
}
"#;
    let used_independently =
        HANDLER_FALLBACK.replace("visible: selected", "visible: selected || current");
    let separate_state = HANDLER_FALLBACK
        .replace(
            "let controlled",
            "state initial: Bool = current\n    let controlled",
        )
        .replace("visible: selected", "visible: selected || initial");
    let independent_channel =
        HANDLER_FALLBACK.replace("visible: selected", "visible: selected || active");
    let forwarding_only = FORWARDED_FALLBACK
        .replace(
            "    let selected = is_provided(active) ? active : current\n    let fallback = active ?? current\n",
            "",
        )
        .replace(
            "col(visible: selected) { Child(active <=>? active) }",
            "Child(active <=>? active)",
        );
    let different_default =
        HANDLER_FALLBACK.replace("state current: Bool = false", "state current: Bool = true");
    let unbacked = HANDLER_FALLBACK
        .replace("inout active: Bool = state(false)", "inout? active: Bool")
        .replace(
            "!controlled ? current : active",
            "is_provided(active) ? active : current",
        );
    let different_write = HANDLER_FALLBACK.replace(
        GUARDED_WRITE,
        "set current = !next\n                emit write_intent(active, next)",
    );
    for source in [
        same_type_and_initializer,
        &used_independently,
        &separate_state,
        &independent_channel,
        &forwarding_only,
        &different_default,
        &unbacked,
        &different_write,
    ] {
        expect_warnings(source, RULE, 0);
    }
}
