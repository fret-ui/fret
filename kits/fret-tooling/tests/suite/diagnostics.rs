use std::path::Path;

use fret_data::{asset::MemoryAssetProvider, parse_blueprint};
use fret_tooling::{
    Applicability, ByteSpan, Diagnostic, DocumentIndex, RelatedSpan, Severity, Source, TextEdit,
    apply_fixes,
    catalog::{ProjectCatalog, TagScope},
    check_blueprint, check_error,
    project::{MemoryPackageFs, compile_project},
    source_diagnostics,
};
use serde_json::{Value, json};

#[test]
fn compiler_suggestions_reach_tooling_through_packages_and_blueprints() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "app/fret.toml",
        "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    for (body, code, severity, message, suggestion) in [
        (
            "frame(offset_x: 2dp)",
            "E205",
            Severity::Error,
            "unknown built-in property `offset_x`",
            "use `offset_inline` for layout placement",
        ),
        (
            "frame(offset_y: 2dp)",
            "E205",
            Severity::Error,
            "unknown built-in property `offset_y`",
            "use `offset_block` for layout placement",
        ),
        (
            "row(min_w: 24dp, w: .fill)",
            "E205",
            Severity::Error,
            "unknown built-in property `min_w`",
            "use `w: clamp(min, preferred, max)` instead",
        ),
        (
            r#"listbox { text("A"); text("B") }"#,
            "stacked_frame_control_children",
            Severity::Warning,
            "unpositioned children of `listbox` share one frame cell",
            "wrap the children in `row` or `col`, or position them explicitly",
        ),
    ] {
        let source = format!("@fret(1)\nexport component Main() {{ {body} }}\n");
        fs.insert_text("app/src/main.fret", &source);
        let package =
            compile_project(&fs, Path::new("app"), |path| path.display().to_string()).unwrap();
        let standalone = match parse_blueprint(&source) {
            Ok(blueprint) => {
                check_blueprint(&blueprint, &mut MemoryAssetProvider::default(), &[]).1
            }
            Err(error) => check_error(&error, "main.fret", &[]),
        };

        for diagnostics in [package.diagnostics, standalone] {
            let issue = diagnostics.iter().find(|item| item.code == code).unwrap();
            assert_eq!(issue.severity, severity);
            assert_eq!(issue.message, message);
            assert_eq!(issue.help(), Some(suggestion));
            let encoded = serde_json::to_value(issue).unwrap();
            assert_eq!(encoded["fix"], suggestion);
            assert_eq!(encoded["edits"], json!([]));
        }
    }
}

#[test]
fn unambiguous_size_bounds_produce_versioned_edits_for_packages_and_blueprints() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "app/fret.toml",
        "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    for (body, from, to) in [
        (
            "row(min_w: 24dp, h: 30dp)",
            "min_w: 24dp",
            "w: clamp(24dp, .fit, .unbounded)",
        ),
        (
            "row(max_w: 240dp)",
            "max_w: 240dp",
            "w: clamp(0dp, .fit, 240dp)",
        ),
        (
            "row { when .hover { min_h /* keep */: 32dp } }",
            "min_h /* keep */: 32dp",
            "h /* keep */: clamp(32dp, .fit, .unbounded)",
        ),
        (
            "row(max_h: 28px)",
            "max_h: 28px",
            "h: clamp(0dp, .fit, 28px)",
        ),
        (
            "row { when .hover { max_h: 28dp } }",
            "max_h: 28dp",
            "h: clamp(0dp, .fit, 28dp)",
        ),
    ] {
        let text = format!("@fret(1)\n// 🦊\nexport component Main() {{ {body} }}\n");
        fs.insert_text("app/src/main.fret", &text);
        let package =
            compile_project(&fs, Path::new("app"), |path| path.display().to_string()).unwrap();
        let error = parse_blueprint(&text).unwrap_err();
        for diagnostics in [package.diagnostics, check_error(&error, "main.fret", &[])] {
            let [issue] = diagnostics.as_slice() else {
                panic!("{body}: {diagnostics:#?}");
            };
            assert_eq!(issue.code, "E205", "{body}: {issue:#?}");
            assert_eq!(issue.applicability, Some(Applicability::MachineApplicable));
            assert!(issue.help().is_none());
            let start = text.find(from).unwrap();
            assert_eq!(
                issue.edits,
                [TextEdit::new(start, start + from.len(), to.into())]
            );
            let source = Source::new(&issue.uri, &text);
            let fixed = apply_fixes(&source, &diagnostics).unwrap();
            assert_eq!(fixed.text(), text.replace(from, to));
            assert!(parse_blueprint(fixed.text()).is_ok(), "{fixed:?}");
        }
    }
}

#[test]
fn size_bounds_with_competing_slots_or_complex_values_keep_help() {
    for (body, count) in [
        ("row(min_w: 24dp, w: .fill)", 1),
        ("row(max_w: 240dp) { when .hover { w: 30dp } }", 1),
        ("row(min_h: 24dp, size: 30dp)", 1),
        ("row(min_h: 24dp) { when .hover { h: 30dp } }", 1),
        ("row(min_w: 24dp, max_w: 240dp)", 2),
        ("row(max_h: max(24dp, 28dp))", 1),
        ("row(min_w: -24dp)", 1),
    ] {
        let text = format!("@fret(1)\nexport component Main() {{ {body} }}\n");
        let error = parse_blueprint(&text).unwrap_err();
        let diagnostics = check_error(&error, "main.fret", &[]);
        let bounds: Vec<_> = diagnostics
            .iter()
            .filter(|issue| issue.code == "E205" && issue.help().is_some())
            .collect();
        assert_eq!(bounds.len(), count, "{body}: {diagnostics:#?}");
        assert!(bounds.iter().all(|issue| issue.edits.is_empty()));
    }
}

#[test]
fn diagnostics_keep_the_previous_json_shape_without_optional_fields() {
    let diagnostic = Diagnostic::unresolved("skin.fret", "unavailable");
    assert_eq!(
        serde_json::to_value(&diagnostic).unwrap(),
        json!({
            "severity": "error",
            "code": "E000_COMPILER",
            "uri": "skin.fret",
            "version": null,
            "span": {"start": 0, "end": 0},
            "message": "unavailable",
            "fix": null,
            "edits": []
        })
    );
}

#[test]
fn applicability_and_related_spans_have_stable_wire_values() {
    let mut diagnostic = Diagnostic::unresolved("skin.fret", "unavailable");
    diagnostic.related_spans.push(RelatedSpan::new(
        "library.fret".into(),
        ByteSpan { start: 13, end: 21 },
        "Declared here".into(),
    ));
    for (applicability, name) in [
        (Applicability::MachineApplicable, "machine_applicable"),
        (Applicability::MaybeIncorrect, "maybe_incorrect"),
        (Applicability::HasPlaceholders, "has_placeholders"),
        (Applicability::Unspecified, "unspecified"),
    ] {
        diagnostic.applicability = Some(applicability);
        let encoded: Value = serde_json::to_value(&diagnostic).unwrap();
        assert_eq!(encoded["applicability"], name);
        assert_eq!(
            encoded["related_spans"],
            json!([{
                "uri": "library.fret",
                "span": {"start": 13, "end": 21},
                "message": "Declared here"
            }])
        );
        assert_eq!(
            serde_json::from_value::<Applicability>(encoded["applicability"].clone()).unwrap(),
            applicability
        );
        assert_eq!(
            serde_json::from_value::<Vec<RelatedSpan>>(encoded["related_spans"].clone()).unwrap(),
            diagnostic.related_spans
        );
    }
}

#[test]
fn diagnostic_spans_are_versioned_and_slice_the_authored_controller_name() {
    let source =
        "@fret(1)\n// Écran 🐿\nexport component Panel() wraps headless::MissingControl { box }\n";
    let index = DocumentIndex::new("panel.fret", source);
    let catalog = ProjectCatalog::default();
    let diagnostics = source_diagnostics(&index, catalog.descriptors(), &TagScope::default());
    let issue = diagnostics
        .into_iter()
        .find(|issue| issue.code().as_str() == "descriptor.unknown-controller")
        .unwrap()
        .into_diagnostic();
    assert_eq!(
        &source[issue.span.start..issue.span.end],
        "headless::MissingControl"
    );
    assert_eq!(issue.version.as_deref(), Some(index.revision()));
    assert!(issue.compact().starts_with("panel.fret:3:"));
}

#[test]
fn publication_keeps_source_errors_with_their_full_diagnostics() {
    use fret_tooling::{diagnostics::projection_errors, semantic::Projection};

    let index = DocumentIndex::new(
        "panel.fret",
        concat!(
            "@fret(1)\n",
            "component Child(inout checked: Bool = state(false)) { box }\n",
            "export component Panel(inout enabled: Bool = state(false)) wraps headless::MissingControl {\n",
            "    Child(checked: enabled)\n",
            "}\n",
        ),
    );
    let catalog = ProjectCatalog::default();
    let scope = TagScope::default();
    let diagnostics = source_diagnostics(&index, catalog.descriptors(), &scope);
    assert!(
        diagnostics
            .iter()
            .any(|item| item.severity() == Severity::Warning)
    );
    let expected: Vec<_> = diagnostics
        .into_iter()
        .filter(|item| item.severity() == Severity::Error)
        .collect();
    assert_eq!(expected.len(), 1);
    let projection = Projection::new(&index, Default::default());
    assert_eq!(
        projection_errors(&projection, &[], catalog.descriptors(), &scope),
        expected
    );
}

#[test]
fn editor_diagnostics_classify_fill_syntax_at_the_conflicting_token() {
    let catalog = ProjectCatalog::default();
    for (fill, expected) in [
        ("fill editor()", Some(("E410", ")"))),
        ("fill editor(/* c */)", Some(("E410", ")"))),
        ("fill editor(label: x, _)", Some(("E101", "_"))),
        ("fill editor(label: x, label: x)", Some(("E410", "label"))),
        ("fill editor(label: x, hint: x)", Some(("E207", "x"))),
        ("fill editor(x, x)", Some(("E207", "x"))),
        ("fill editor(_, _)", None),
        ("fill editor(label: title)", None),
        ("fill", None),
    ] {
        let body = if fill == "fill editor(label: title)" {
            "text(title)"
        } else {
            "frame"
        };
        let source = format!(
            "@fret(1)\ncomponent Field() {{ row {{ slot; slot editor(label: \"Edit\", hint: \"Field\") }} }}\nexport component Main() {{ Field() {{ {fill} {{ {body} }} }} }}\n"
        );
        let index = DocumentIndex::new("main.fret", &source);
        let issues = source_diagnostics(&index, catalog.descriptors(), &TagScope::default());
        if let Some((code, token)) = expected {
            let [issue] = issues.as_slice() else {
                panic!("{fill}: {issues:#?}");
            };
            assert_eq!(issue.code().as_str(), code, "{issue:?}");
            if code == "E207" {
                let first = source.rfind(fill).unwrap() + fill.find(token).unwrap();
                assert_eq!(issue.related().len(), 1, "{issue:?}");
                assert_eq!(
                    issue.related()[0].span().bytes,
                    ByteSpan {
                        start: first,
                        end: first + token.len()
                    }
                );
            }
            let offset = source.rfind(fill).unwrap() + fill.rfind(token).unwrap();
            assert_eq!(
                issue.primary().bytes,
                ByteSpan {
                    start: offset,
                    end: offset + token.len()
                }
            );
        } else {
            assert!(issues.is_empty(), "{fill}: {issues:#?}");
        }
    }
}

#[test]
fn apply_fixes_skips_edits_that_are_not_machine_applicable() {
    let source = Source::new("skin.fret", "before");
    let mut diagnostic = Diagnostic::unresolved(source.uri(), "replace before");
    diagnostic.version = Some(source.version().to_owned());
    diagnostic.edits.push(TextEdit::new(0, 6, "after".into()));
    for applicability in [
        Applicability::MaybeIncorrect,
        Applicability::HasPlaceholders,
        Applicability::Unspecified,
    ] {
        diagnostic.applicability = Some(applicability);
        assert_eq!(
            apply_fixes(&source, std::slice::from_ref(&diagnostic)).unwrap(),
            source
        );
    }
    diagnostic.applicability = Some(Applicability::MachineApplicable);
    assert_eq!(
        apply_fixes(&source, &[diagnostic.clone(), diagnostic])
            .unwrap()
            .text(),
        "after"
    );
}

#[test]
fn external_source_diagnostic_builders_project_warning_related_and_revision_matched_fixes() {
    use fret_tooling::{
        diagnostics::{QuickFix, SourceDiagnostic, SourceDiagnosticCode},
        semantic::Location,
    };

    let text = "@fret(1)\nexport component Demo() { frame }\n";
    let index = DocumentIndex::new("demo.fret", text);
    let primary = index.span(fret_syntax::TextRange::new(0, 8)).unwrap();
    let related_span = index.span(fret_syntax::TextRange::new(9, 15)).unwrap();
    let matching_fix = QuickFix::new(
        "Use frame".to_owned(),
        index.revision().to_owned(),
        vec![TextEdit::new(0, 8, "@fret(1)".into())],
    );
    let stale_fix = QuickFix::new(
        "Stale edit".to_owned(),
        "wrong-revision".to_owned(),
        vec![TextEdit::new(0, 8, "bad".into())],
    );
    let diag = SourceDiagnostic::new(
        &index,
        SourceDiagnosticCode::UnusedBinding,
        primary,
        "custom warning".into(),
    )
    .with_severity(Severity::Warning)
    .with_inferred(true)
    .with_help("fallback guidance")
    .with_related(Location::new(&index, related_span))
    .with_fix(stale_fix)
    .with_fix(matching_fix);

    assert_eq!(diag.severity(), Severity::Warning);
    assert!(diag.inferred());
    assert_eq!(diag.help(), Some("fallback guidance"));
    assert_eq!(diag.fixes().len(), 1);
    let full = diag.clone().into_diagnostic();
    assert_eq!(full.severity, Severity::Warning);
    assert_eq!(full.applicability, Some(Applicability::MachineApplicable));
    assert_eq!(full.fix.as_deref(), Some("Use frame"));
    assert_eq!(full.related_spans.len(), 1);
    let (projected, related) = diag.into_parts();
    assert_eq!(projected.severity, Severity::Warning);
    assert_eq!(
        projected.applicability,
        Some(Applicability::MachineApplicable)
    );
    assert_eq!(projected.fix.as_deref(), Some("Use frame"));
    assert_eq!(related.len(), 1);
    assert!(projected.related_spans.is_empty());
}
