use crate::support::Bundle;
use fret_compiler::{CompileOptions, CompileOutput, MemoryPackageFs, Severity, compile_package};
use fret_loader::{BundleRole, ROM_NODE_SECRET, RomRecordTag, SafeBytes, SectionKind};

fn compile_source(source: &str) -> CompileOutput {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "ui/fret.toml",
        "[package]\nname = 'ui'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    fs.insert_text("ui/src/main.fret", format!("@fret(1)\n{source}"));
    compile_package(&fs, "ui", None, &CompileOptions::default())
}

fn rom_string(pool: SafeBytes<'_>, id: u32) -> Option<&str> {
    let count = pool.u32_le(0)?;
    if id >= count {
        return None;
    }
    let entry = 32 + id as usize * 8;
    let offset = pool.u32_le(entry)? as usize;
    let len = pool.u32_le(entry + 4)? as usize;
    std::str::from_utf8(pool.slice(32 + count as usize * 8 + offset, len)?).ok()
}

fn node_flags_by_name(fretb: &[u8]) -> Vec<(String, u16)> {
    let bundle = Bundle::verify(fretb, BundleRole::App, None);
    let strings = SafeBytes::new(bundle.require_section(SectionKind::StringAndSymPool));
    let rom = SafeBytes::new(bundle.require_section(SectionKind::TemplateRom));
    let template_count = rom.u32_le(0).unwrap() as usize;
    let mut offset = 16;
    let mut nodes = Vec::new();
    for _ in 0..template_count {
        let binding_count = rom.u32_le(offset + 8).unwrap() as usize;
        let record_count = rom.u32_le(offset + 12).unwrap() as usize;
        offset += 16;
        for _ in 0..record_count {
            let tag = rom.u16_le(offset).unwrap();
            let refs = usize::from(rom.u16_le(offset + 2).unwrap());
            let name_id = rom.u32_le(offset + 8).unwrap();
            let flags = rom.u16_le(offset + 16).unwrap();
            let words = usize::from(rom.u16_le(offset + 18).unwrap());
            if tag == RomRecordTag::Node as u16
                && let Some(name) = rom_string(strings, name_id)
            {
                nodes.push((name.to_owned(), flags));
            }
            offset += 20 + refs * 4 + words * 4;
        }
        offset += binding_count * 20;
    }
    nodes
}

#[test]
fn sensitive_text_editors_emit_rom_node_secret_only_when_secret_true() {
    let output = compile_source(
        r#"
export component Vault() {
    state pw: String = ""
    state plain: String = ""
    state note: String = ""
    state bio: String = ""
    col {
        text_input(value <=> pw, secret: true, w: 180dp, h: 32dp)
        text_input(value <=> plain, w: 180dp, h: 32dp)
        text_input(value <=> plain, secret: false, w: 180dp, h: 32dp)
        text_area(value <=> note, secret: true, w: 180dp, h: 72dp)
        text_area(value <=> bio, w: 180dp, h: 72dp)
    }
}
"#,
    );
    assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
    let fretb = output.fretb.as_deref().expect("compiled bundle");
    let editors: Vec<(String, bool)> = node_flags_by_name(fretb)
        .into_iter()
        .filter(|(name, _)| matches!(name.as_str(), "text_input" | "text_area"))
        .map(|(name, flags)| (name, flags & ROM_NODE_SECRET != 0))
        .collect();
    assert_eq!(
        editors,
        vec![
            ("text_input".into(), true),
            ("text_input".into(), false),
            ("text_input".into(), false),
            ("text_area".into(), true),
            ("text_area".into(), false),
        ]
    );
}

#[test]
fn secret_type_wrapper_modifier_and_builtin_are_rejected() {
    for source in [
        "export component App(value: Secret<String>) { row }",
        "extern secret token: String = \"auth.token\"\nexport component App() { row }",
        "export component App(value: String) { text(secret(value)) }",
    ] {
        let output = compile_source(source);
        assert!(output.fretb.is_none(), "expected rejection for:\n{source}");
        assert!(
            output
                .diagnostics
                .iter()
                .any(|d| d.severity == Severity::Error),
            "expected error diagnostic for:\n{source}\n{:#?}",
            output.diagnostics
        );
    }

    // `secret` remains a valid ordinary identifier name for externs and states.
    let ordinary = compile_source(
        r#"
extern secret: String = "auth.secret"
export component App() {
    text_input(value <=> secret, secret: true, w: 180dp, h: 32dp)
}
"#,
    );
    assert!(
        ordinary.diagnostics.is_empty(),
        "{:#?}",
        ordinary.diagnostics
    );
    assert!(ordinary.fretb.is_some());
}

#[test]
fn text_editor_aliases_and_const_bool_emit_rom_node_secret() {
    let output = compile_source(
        r#"
const masked: Bool = true
const plain: Bool = false
export component Aliases() {
    state a: String = ""
    state b: String = ""
    state c: String = ""
    state d: String = ""
    col {
        TextInput(value <=> a, secret: true, w: 180dp, h: 32dp)
        TextArea(value <=> b, secret: masked, w: 180dp, h: 72dp)
        text_input(value <=> c, secret: !false, w: 180dp, h: 32dp)
        text_area(value <=> d, secret: plain, w: 180dp, h: 72dp)
    }
}
"#,
    );
    assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
    let fretb = output.fretb.as_deref().expect("compiled bundle");
    let editors: Vec<(String, bool)> = node_flags_by_name(fretb)
        .into_iter()
        .filter(|(name, _)| {
            matches!(
                name.as_str(),
                "TextInput" | "TextArea" | "text_input" | "text_area"
            )
        })
        .map(|(name, flags)| (name, flags & ROM_NODE_SECRET != 0))
        .collect();
    assert_eq!(
        editors,
        vec![
            ("TextInput".into(), true),
            ("TextArea".into(), true),
            ("text_input".into(), true),
            ("text_area".into(), false),
        ]
    );
}

#[test]
fn dynamic_conditional_or_composite_secret_editor_is_rejected_at_compile_time() {
    for (label, source, expected_code) in [
        (
            "dynamic state",
            r#"
export component App() {
    state flag: Bool = true
    text_input(secret: flag, w: 180dp, h: 32dp)
}
"#,
            "E205",
        ),
        (
            "dynamic extern",
            r#"
extern readonly flag: Bool = "ui.flag"
export component App() {
    text_area(secret: flag, w: 180dp, h: 72dp)
}
"#,
            "E205",
        ),
        (
            "component parameter",
            r#"
component Input(masked: Bool = true) {
    text_input(secret: masked, w: 180dp, h: 32dp)
}
export component App() { Input(masked: true) }
"#,
            "E205",
        ),
        (
            "alias dynamic flag",
            r#"
export component App() {
    state flag: Bool = true
    TextInput(secret: flag, w: 180dp, h: 32dp)
}
"#,
            "E205",
        ),
        (
            "conditional when block",
            r#"
export component App() {
    state flag: Bool = true
    text_input(w: 180dp, h: 32dp) {
        when flag { secret: true }
    }
}
"#,
            "E205",
        ),
        (
            "composite struct field projection",
            r#"
struct Creds { token: String }
export component App() {
    state creds: Creds = { token: "" }
    text_input(value <=> creds.token, secret: true, w: 180dp, h: 32dp)
}
"#,
            "E410",
        ),
    ] {
        let output = compile_source(source);
        assert!(
            output.fretb.is_none(),
            "{label}: expected compilation failure\n{source}"
        );
        assert!(
            output
                .diagnostics
                .iter()
                .any(|d| d.severity == Severity::Error && d.code == expected_code),
            "{label}: expected {expected_code}, got:\n{:#?}",
            output.diagnostics
        );
    }
}
