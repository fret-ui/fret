use fret_compiler::{CompileOptions, CompileOutput, MemoryPackageFs, compile_package};

fn compile(source: &str, suppress_lint: bool) -> CompileOutput {
    let mut files = MemoryPackageFs::new();
    let mut manifest = String::from(
        "[package]\nname = 'recursion'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n",
    );
    if suppress_lint {
        manifest.push_str("[lints]\nrecursive_component_without_portal = 'allow'\n");
    }
    files.insert_text("fret.toml", manifest);
    files.insert_text("main.fret", source);
    compile_package(&files, "", None, &CompileOptions::default())
}

#[test]
fn terminal_recursive_calls_emit_e216() {
    for (depth, body) in [
        ("2", "App()"),
        ("3, remaining as rem", "if rem >= 0 { App() }"),
        ("3, remaining as rem", "let rem = 1\nif rem > 0 { App() }"),
    ] {
        let output = compile(
            &format!("@fret(1)\nexport component App() @max_depth({depth}) {{ col {{ {body} }} }}"),
            false,
        );
        assert!(output.fretb.is_none());
        assert!(
            output
                .diagnostics
                .iter()
                .any(|diag| diag.code == "E216" && diag.message.contains("survives")),
            "{:?}",
            output.diagnostics
        );
    }
}

#[test]
fn terminal_depth_short_circuits_dynamic_guards() {
    for (param, guard) in [
        ("expanded", "rem > 0 && expanded"),
        ("collapsed", "!(rem == 0 || collapsed)"),
    ] {
        let output = compile(
            &format!(
                "@fret(1)\nexport component App({param}: Bool = false) @max_depth(3, remaining as rem) {{ col {{ if {guard} {{ App({param}: {param}) }} }} }}"
            ),
            true,
        );
        assert!(output.fretb.is_some(), "{guard}: {:?}", output.diagnostics);
    }
}

#[test]
fn recursive_branching_charges_every_expanded_instance() {
    for depth in [5, 6] {
        let output = compile(
            &format!(
                "@fret(1)\nexport component App() @max_depth({depth}, remaining as rem) {{ col {{ if rem > 0 {{ App(); App() }} }} }}"
            ),
            false,
        );
        assert_eq!(
            output.fretb.is_some(),
            depth == 5,
            "{:?}",
            output.diagnostics
        );
        assert_eq!(
            output
                .diagnostics
                .iter()
                .any(|diag| diag.code == "E216" && diag.message.contains("32-template")),
            depth == 6
        );
    }
}

#[test]
fn bounded_scc_and_portal_lint() {
    let source = r#"@fret(1)
export component App() @max_depth(3, remaining as rem) {
    col { if rem > 0 { Child() } }
}
component Child() @max_depth(3, remaining as rem) {
    col { if rem > 0 { App() } }
}
"#;
    for suppress_lint in [false, true] {
        let output = compile(source, suppress_lint);
        assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
        let warnings = output
            .diagnostics
            .iter()
            .filter(|diag| diag.code == "recursive_component_without_portal")
            .count();
        assert_eq!(warnings, if suppress_lint { 0 } else { 2 });
    }
}
