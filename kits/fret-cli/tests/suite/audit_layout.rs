use std::{fs, process::Command};

use serde_json::{Value, json};

fn audit(body: &str, options: &[&str], pass: bool) -> String {
    let dir = tempfile::tempdir().unwrap();
    let source = format!(
        r#"@fret(1)
action activate() = "activate"
export component Main() {{ col(w: .fill, h: .fill) {{ {body} }} }}"#
    );
    fs::write(dir.path().join("test.fret"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_fret"))
        .current_dir(dir.path())
        .args(["audit-layout", "test.fret"])
        .args(options)
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        output.status.code(),
        Some(i32::from(!pass)),
        "{options:?} {stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    stdout
}

fn report(body: &str, options: &[&str], pass: bool) -> Value {
    let mut args = vec!["--format", "json"];
    args.extend_from_slice(options);
    serde_json::from_str(&audit(body, &args, pass)).unwrap()
}

fn finding<'a>(report: &'a Value, rule: &str) -> &'a Value {
    report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["rule_id"] == rule)
        .unwrap_or_else(|| panic!("missing {rule}: {report}"))
}

#[test]
fn default_cpu_matrix_passes_in_both_formats() {
    let body = r#"text("Ready", w: 150dp, h: 40dp)"#;
    let human = audit(body, &["--format=human"], true);
    assert!(
        human.contains("9 cells tested, 9 passed, 0 failed, 0 limited, 0 unique findings"),
        "{human}"
    );
    let result = report(body, &[], true);
    assert_eq!(
        result["summary"],
        json!({"tested":9, "passed":9, "failed":0, "limited":0, "unique_findings":0})
    );
    assert_eq!(result["limited_cells"], json!([]));
    assert_eq!(result["findings"], json!([]));
    for (i, (width, height)) in [(1280, 800), (1440, 900), (1920, 1080)]
        .into_iter()
        .enumerate()
    {
        for (j, scale) in [1.0, 1.5, 2.0].into_iter().enumerate() {
            assert_eq!(
                result["cells"][3 * i + j],
                json!({"width":width, "height":height, "scale":scale})
            );
        }
    }
}

#[test]
fn viewport_overflow_groups_only_failing_sizes_and_scales() {
    let result = report(
        "frame(w: 180dp, h: 30dp)",
        &["--sizes=120x80,240x80", "--scales", "1,1.5"],
        false,
    );
    assert_eq!(
        result["summary"],
        json!({"tested":4,"passed":2,"failed":2,"limited":0,"unique_findings":1}),
        "{result}"
    );
    let cells = finding(&result, "clipped_child")["cells"]
        .as_array()
        .unwrap();
    assert_eq!(cells.len(), 2);
    for (cell, scale) in cells.iter().zip([1.0, 1.5]) {
        assert_eq!(cell["width"], 120);
        assert_eq!(cell["height"], 80);
        assert_eq!(cell["scale"], scale);
        assert_eq!(cell["overflow_px"][2], 60.0);
    }
}

#[test]
fn clipping_container_is_reported_in_human_output() {
    let output = audit(
        "row(w: 100dp, h: 40dp, overflow: .clip) { frame(w: 160dp, h: 20dp) }",
        &["--size=240x120", "--scale=1.5"],
        false,
    );
    assert!(
        output.contains("clipped_child") && output.contains("240x120 @ 1.5x"),
        "{output}"
    );
}

#[test]
fn explicit_zero_click_targets_fail_but_decorative_spacers_pass() {
    let result = report(
        r#"
        row(w: 0dp, h: 24dp) { on press => emit activate() }
        row(w: 40dp, h: 0dp, role: .button) { on press => emit activate() }
        frame(w: 0dp, h: 10dp)
    "#,
        &["--size=300x160", "--scale=1"],
        false,
    );
    assert_eq!(result["summary"]["unique_findings"], 2, "{result}");
    for rule in ["zero_width", "zero_height"] {
        finding(&result, rule);
    }
}

#[test]
fn wrapped_text_exceeds_a_clipped_single_line_bar() {
    let result = report(
        r#"
        row(w: 96dp, h: 32dp, overflow: .clip) {
            text("A long label with many words that should wrap", w: 90dp, h: 32dp, overflow: .clip)
        }
    "#,
        &["--size=300x160", "--scale=1"],
        false,
    );
    let text = &finding(&result, "truncated_text")["cells"][0]["measurements"];
    assert_eq!(text["available"][1], 32.0);
    assert!(text["measured"][1].as_f64().unwrap() > 32.0);
}

#[test]
fn toolbar_collision_is_one_finding_across_default_matrix() {
    let result = report(
        r#"
        row {
            text("Power cell A", w: 65dp, font_size: 16px, truncate: true, max_lines: 1)
            text("Power cell B", w: 65dp, font_size: 16px, truncate: true, max_lines: 1)
            text("Power cell C", w: 65dp, font_size: 16px, truncate: true, max_lines: 1)
        }
    "#,
        &[],
        false,
    );
    assert_eq!(result["summary"]["failed"], 9, "{result}");
    let collision = finding(&result, "layout.sibling_truncation_collision");
    assert_eq!(collision["verdict"], "fail");
    assert_eq!(collision["status"], "enforced");
    assert_eq!(collision["cells"].as_array().unwrap().len(), 9);
    assert_eq!(collision["related_spans"].as_array().unwrap().len(), 3);
    assert_eq!(collision["cells"][0]["measurements"]["kind"], "text");
    let evidence = &collision["cells"][0]["truncation_collision"];
    assert_eq!(evidence["visible"], "Power…", "{result}");
    assert_eq!(
        evidence["originals"],
        json!(["Power cell A", "Power cell B", "Power cell C"])
    );
}

#[test]
fn mock_data_drives_sibling_button_labels_in_preview_and_audit() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("buttons.fret"),
        r#"@fret(1)
extern caption: String = "host.caption"
export component Main() {
    row {
        button(w: 80dp, h: 32dp, align_y: .center) {
            text("Power cell A", w: 65dp, max_lines: 1, truncate: true, selectable: false)
        }
        button(w: 80dp, h: 32dp, align_y: .center) {
            text(caption, w: 65dp, max_lines: 1, truncate: true, selectable: false)
        }
    }
}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("mock.json"),
        r#"{"host":{"caption":"Power cell B"}}"#,
    )
    .unwrap();
    let run = |command: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_fret"))
            .current_dir(dir.path())
            .args(command)
            .args([
                "buttons.fret",
                "--data=mock.json",
                "--format=json",
                "--size=320x100",
                "--scale=1.5",
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"))
    };
    let checked = run(&["preview", "--check", "--oracle"]);
    let audited = run(&["audit-layout"]);
    let expected = finding(&checked["oracle"], "layout.sibling_truncation_collision");
    let actual = finding(&audited, "layout.sibling_truncation_collision");
    assert_eq!(actual["cells"][0]["measurements"], expected["measurements"]);
    assert_eq!(
        actual["cells"][0]["truncation_collision"],
        expected["measurements"]["truncation_collision"]
    );
    assert_eq!(actual["related_spans"], expected["related_spans"]);
}

#[test]
fn incomplete_layout_coverage_exits_nonzero_and_surfaces_limited_cells() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("gated.fret"),
        r#"@fret(1)
extern readonly show_panel: Bool = "host.show_panel"
export component Main() {
    col(w: .fill, h: .fill) {
        if show_panel {
            frame(w: 180dp, h: 30dp)
        }
    }
}"#,
    )
    .unwrap();
    // Without --data, `host.show_panel` defaults to false and layout coverage is incomplete.
    let limited_json = Command::new(env!("CARGO_BIN_EXE_fret"))
        .current_dir(dir.path())
        .args([
            "audit-layout",
            "gated.fret",
            "--size=320x120",
            "--scales=1,1.5",
            "--format=json",
        ])
        .output()
        .unwrap();
    assert_eq!(limited_json.status.code(), Some(1), "{limited_json:?}");
    let parsed: Value = serde_json::from_slice(&limited_json.stdout).unwrap();
    assert_eq!(
        parsed["summary"],
        json!({"tested":2,"passed":0,"failed":0,"limited":2,"unique_findings":0}),
        "{parsed}"
    );
    let limited_cells = parsed["limited_cells"].as_array().unwrap();
    assert_eq!(limited_cells.len(), 2, "{parsed}");
    assert_eq!(limited_cells[0]["limits"][0]["kind"], "host_data");
    assert_eq!(limited_cells[0]["limits"][0]["resource"], "host.show_panel");
    assert_eq!(
        limited_cells[0]["limits"][0]["coverage_limit"],
        "host_fixture_incomplete"
    );

    let limited_human = Command::new(env!("CARGO_BIN_EXE_fret"))
        .current_dir(dir.path())
        .args([
            "audit-layout",
            "gated.fret",
            "--size=320x120",
            "--scale=1",
            "--format=human",
        ])
        .output()
        .unwrap();
    assert_eq!(limited_human.status.code(), Some(1), "{limited_human:?}");
    let human = String::from_utf8(limited_human.stdout).unwrap();
    assert!(
        human.contains("1 cells tested, 0 passed, 0 failed, 1 limited, 0 unique findings")
            && human.contains("coverage-limited 320x120 @ 1x")
            && human.contains("host.show_panel"),
        "{human}"
    );

    // Providing --data resolves coverage limits and exits 0.
    fs::write(
        dir.path().join("mock.json"),
        r#"{"host":{"show_panel":true}}"#,
    )
    .unwrap();
    let complete = Command::new(env!("CARGO_BIN_EXE_fret"))
        .current_dir(dir.path())
        .args([
            "audit-layout",
            "gated.fret",
            "--data=mock.json",
            "--size=320x120",
            "--scale=1",
            "--format=json",
        ])
        .output()
        .unwrap();
    assert_eq!(complete.status.code(), Some(0), "{complete:?}");
    let ok: Value = serde_json::from_slice(&complete.stdout).unwrap();
    assert_eq!(
        ok["summary"],
        json!({"tested":1,"passed":1,"failed":0,"limited":0,"unique_findings":0}),
        "{ok}"
    );
}

#[test]
fn responsive_truncation_collision_deduplicates_across_widths_preserving_per_cell_prefix() {
    let result = report(
        r#"
        col(w: 15%) {
            text("PowerCellModuleAlpha01", w: .fill, font_size: 16px, truncate: true, max_lines: 1)
            text("PowerCellModuleBeta02", w: .fill, font_size: 16px, truncate: true, max_lines: 1)
        }
    "#,
        &["--sizes=400x120,700x120", "--scale=1"],
        false,
    );
    assert_eq!(
        result["summary"],
        json!({"tested":2,"passed":0,"failed":2,"limited":0,"unique_findings":1}),
        "{result}"
    );
    let collision = finding(&result, "layout.sibling_truncation_collision");
    let cells = collision["cells"].as_array().unwrap();
    assert_eq!(cells.len(), 2, "{result}");
    let narrow_visible = cells[0]["truncation_collision"]["visible"]
        .as_str()
        .unwrap();
    let wide_visible = cells[1]["truncation_collision"]["visible"]
        .as_str()
        .unwrap();
    assert_ne!(
        narrow_visible, wide_visible,
        "expected distinct width-dependent visible prefixes: {result}"
    );
    assert!(narrow_visible.ends_with('…'));
    assert!(wide_visible.ends_with('…'));
    assert!(wide_visible.len() > narrow_visible.len());
}

#[test]
fn sibling_collision_waiver_matches_consistent_rule_id_and_preserves_evidence() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("toolbar.fret"),
        r#"@fret(1)
export component Main() {
    col(w: .fill, h: .fill) {
        text("Power cell A", w: 65dp, font_size: 16px, truncate: true, max_lines: 1)
        text("Power cell B", w: 65dp, font_size: 16px, truncate: true, max_lines: 1)
    }
}"#,
    )
    .unwrap();
    let baseline = dir.path().join("fret-audit-baseline.toml");
    let run = |format: &str, expect_code: i32| {
        let output = Command::new(env!("CARGO_BIN_EXE_fret"))
            .current_dir(dir.path())
            .args([
                "audit-layout",
                "toolbar.fret",
                "--size=320x120",
                "--scale=1",
                &format!("--format={format}"),
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(expect_code), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };

    // Waiving plain `truncated_text` must NOT waive `layout.sibling_truncation_collision`.
    fs::write(
        &baseline,
        r#"
[[waiver]]
rule = "truncated_text"
file = "toolbar.fret"
owner = "design-system"
rationale = "Only waives plain truncation"
expires = 9999-12-31
"#,
    )
    .unwrap();
    let unwaived: Value = serde_json::from_str(&run("json", 1)).unwrap();
    assert_eq!(unwaived["summary"]["failed"], 1, "{unwaived}");
    assert!(
        finding(&unwaived, "layout.sibling_truncation_collision")
            .get("baseline")
            .is_none()
    );

    // Active waiver for `layout.sibling_truncation_collision` exits 0 AND preserves evidence.
    fs::write(
        &baseline,
        r#"
[[waiver]]
rule = "layout.sibling_truncation_collision"
file = "toolbar.fret"
owner = "design-system"
rationale = "Tracked toolbar copy cleanup"
expires = 9999-12-31
"#,
    )
    .unwrap();
    let waived_json: Value = serde_json::from_str(&run("json", 0)).unwrap();
    assert_eq!(waived_json["summary"]["failed"], 0, "{waived_json}");
    assert_eq!(waived_json["summary"]["passed"], 1, "{waived_json}");
    let waived_finding = finding(&waived_json, "layout.sibling_truncation_collision");
    assert_eq!(waived_finding["baseline"]["owner"], "design-system");
    assert_eq!(waived_finding["baseline"]["expired"], false);
    let waived_human = run("human", 0);
    assert!(
        waived_human.contains("waived (design-system, 9999-12-31)"),
        "{waived_human}"
    );

    // Expired waiver exits 1 AND preserves expired waiver metadata.
    fs::write(
        &baseline,
        r#"
[[waiver]]
rule = "layout.sibling_truncation_collision"
file = "toolbar.fret"
owner = "design-system"
rationale = "Tracked toolbar copy cleanup"
expires = 2000-01-01
"#,
    )
    .unwrap();
    let expired_json: Value = serde_json::from_str(&run("json", 1)).unwrap();
    assert_eq!(expired_json["summary"]["failed"], 1, "{expired_json}");
    let expired_finding = finding(&expired_json, "layout.sibling_truncation_collision");
    assert_eq!(expired_finding["baseline"]["expired"], true);
    let expired_human = run("human", 1);
    assert!(
        expired_human.contains("expired waiver (design-system, 2000-01-01)"),
        "{expired_human}"
    );
}

#[test]
fn repeated_overrides_and_preview_fixture_options_compose() {
    let result = report(
        "frame(w: 32dp, h: 24dp)",
        &[
            "--size=200x150",
            "--size=300x200",
            "--scale=1",
            "--scale=2",
            "--scale=1",
            "--theme=high-contrast",
            "--rtl",
            "--pseudo-l10n",
            "--text-scale=1.2",
            "--entry=Main",
            "--root=.",
            "--builtin",
        ],
        true,
    );
    assert_eq!(result["summary"]["passed"], 4);
}
