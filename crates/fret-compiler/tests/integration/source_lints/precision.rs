use super::*;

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
fn precision_follows_prelude_math_operands_only() {
    let rule = "int_to_number_precision_loss";
    for call in [
        "sqrt(big)",
        "hypot(big, 1)",
        "hypot(1, big)",
        "sin(big)",
        "cos(big)",
        "atan2(1, big)",
    ] {
        let output = check(
            &format!(
                "export component Main() {{ let big = 9007199254740993; let x = {call}; frame }}"
            ),
            "",
        );
        assert_eq!(
            lint(&output, rule),
            Some(Severity::Warning),
            "{call}: {:?}",
            output.diagnostics
        );
    }
    let output = check(
        "fn sqrt(n: Int) -> Int = n\nexport component Main() { let x = sqrt(9007199254740993); frame }",
        "",
    );
    assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
    assert_eq!(lint(&output, rule), None);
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
