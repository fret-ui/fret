use fret_compiler::{
    CompileOutput, MemoryPackageFs, Severity, SlotCardinality, compile_package_with_contracts,
};

fn compile(source: &str) -> CompileOutput {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname = 'delegation'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n",
    );
    fs.insert_text("main.fret", source);
    compile_package_with_contracts(&fs, "", None, &Default::default())
}

#[test]
fn slot_delegation_inherits_payload_and_repeated_anchor_contract() {
    let source = r#"@fret(1)
component Leaf(items: List<Int>) {
    col {
        for item in items key item {
            frame { slot body(anchor: true, count: item, label: "Leaf") { text("Fallback") } }
        }
    }
}
component Wrapper() {
    Leaf(items: [1, 2]) { export slot body }
}
export component Outer() {
    Wrapper() { fill body => slot editor }
}
export component Main() {
    col {
        Outer()
        Outer() { fill editor(label: title, count: number) { text(f"{title}: {number}") } }
    }
}
"#;
    let result = compile(source);
    assert!(result.fretb.is_some(), "{:#?}", result.diagnostics);
    let slot = result.component_contracts["main.fret"]
        .values()
        .flat_map(|component| &component.slots)
        .find(|slot| slot.name() == "editor")
        .unwrap();
    assert_eq!(slot.cardinality(), SlotCardinality::ExactOne);
    assert!(slot.anchored() && slot.repeatable() && slot.has_fallback() && !slot.required());
    assert_eq!(
        slot.fields()
            .iter()
            .map(|field| (field.name(), field.ty()))
            .collect::<Vec<_>>(),
        [("count", "Int"), ("label", "String")],
    );
    let ambiguous = compile(&source.replace("text(f\"{title}: {number}\")", "frame; frame"));
    assert!(ambiguous.diagnostics.iter().any(|d| d.code == "E410"));
}

#[test]
fn slot_delegation_preserves_requiredness_and_checks_custom_fallback() {
    let source = r#"@fret(1)
component Leaf() { frame { slot body(anchor: true) } }
component Wrapper() { Leaf() { fill body => slot editor FALLBACK } }
export component Main() { Wrapper() }
"#;
    for fallback in ["", "{}", "{ text(\"one\"); text(\"two\") }"] {
        let result = compile(&source.replace("FALLBACK", fallback));
        assert!(result.fretb.is_none(), "{fallback}");
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code == "E410" && d.severity == Severity::Error),
            "{:#?}",
            result.diagnostics,
        );
    }
    let result = compile(&source.replace("FALLBACK", "{ text(\"replacement\") }"));
    assert!(result.fretb.is_some(), "{:#?}", result.diagnostics);
}

#[test]
fn slot_delegation_keeps_callee_root_cardinality_through_multiple_calls() {
    let source = r#"@fret(1)
component Leaf() { slot inner { text("default") } }
component Wrapper() { Leaf() { export slot inner } }
component Outer() { Wrapper() { fill inner => slot outer } }
export component Main() { frame { Outer() FILL } }
"#;
    for fill in ["", "{ fill outer { text(\"supplied\") } }"] {
        let result = compile(&source.replace("FILL", fill));
        assert!(result.fretb.is_some(), "{:#?}", result.diagnostics);
    }
    let result = compile(&source.replace("FILL", "{ fill outer { frame; frame } }"));
    assert!(result.diagnostics.iter().any(|d| d.code == "E301"));
}

#[test]
fn named_fill_to_bare_slot_delegates_to_default_slot() {
    let source = r#"@fret(1)
component Leaf() {
    row {
        slot accessories { text("inner default") }
    }
}
export component Entry() {
    Leaf() { fill accessories => slot }
}
export component Main() {
    col {
        Entry()
        Entry() { text("caller child") }
    }
}
"#;
    let result = compile(source);
    assert!(result.fretb.is_some(), "{:#?}", result.diagnostics);
    let default_slot = result.component_contracts["main.fret"]
        .values()
        .flat_map(|component| &component.slots)
        .find(|slot| slot.name().is_empty())
        .expect("Entry should expose an unnamed default slot");
    assert!(default_slot.has_fallback() && !default_slot.required());
    assert!(
        result.component_contracts["main.fret"]
            .values()
            .filter(|component| component
                .slots
                .iter()
                .any(|slot| slot.name() == "accessories"))
            .count()
            == 1,
        "only Leaf should expose named `accessories`; Entry delegates it to default `slot`"
    );
}

#[test]
fn slot_delegation_rejects_an_unknown_destination() {
    for call in [
        "Leaf() { fill unknown => slot outer }",
        "col { fill known => slot outer }",
    ] {
        let source = format!(
            "@fret(1)\ncomponent Leaf() {{ col {{ slot known }} }}\nexport component Main() {{ {call} }}\n"
        );
        let result = compile(&source);
        assert!(result.fretb.is_none());
        assert!(
            result.diagnostics.iter().any(|d| d.code == "E410"),
            "{:#?}",
            result.diagnostics
        );
    }
}

#[test]
fn slot_delegation_preserves_relative_and_extrinsic_axes() {
    let source = r#"@fret(1)
component Leaf(flag: Bool) {
    if flag { row(w: 50%) { slot title } }
    else { row(w: 120dp) { slot title } }
}
component Wrapper(flag: Bool) { Leaf(flag: flag) { fill title => slot slot_title } }
export component Main(label: String, flag: Bool) {
    row(w: 240dp) {
        Wrapper(flag: flag) { fill slot_title { text(label, w: 1fr, truncate: true) } }
    }
}
"#;
    let supported = compile(source);
    assert!(supported.fretb.is_some(), "{:#?}", supported.diagnostics);
}

#[test]
fn explicit_delegation_binds_the_inner_field_and_exposes_the_target_signature() {
    let source = r#"@fret(1)
bus Table @deprecated(note: "Old") { extern count: Int }
component Leaf() {
    event edit()
    event save()
    row as export part trigger: Skin<Paint> {
        text("Title") as export part caption: Skin<Paint>
        slot body(value: 42) { text("fallback") }
    }
}
export component Wrapper() {
    Leaf() {
        export on changed = edit
        export on { save @deprecated(note: "Old") }
        export part trigger
        export part { label = caption @deprecated(note: "Old") }
        fill body(value: v) => slot editor(value: v)
    }
}
export component Main() {
    Wrapper() {
        on changed => {}
        fill editor(value: item) { text(f"{item}") }
    }
}
"#;
    for source in [
        source.to_owned(),
        source
            .replace("changed = edit", "edit")
            .replace("on changed", "on edit"),
        source
            .replace("editor(value: v)", "editor(count: v + 1)")
            .replace("editor(value: item)", "editor(count: item)"),
    ] {
        let output = compile(&source);
        assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
        let slot = output.component_contracts["main.fret"]
            .values()
            .flat_map(|component| &component.slots)
            .find(|slot| slot.name() == "editor")
            .unwrap();
        assert_eq!(slot.fields()[0].ty(), "Int");
        assert!(slot.has_fallback());
    }
    for bad in [
        source.replace("body(value: v)", "body(unknown: v)"),
        source.replace("editor(value: v)", "editor(value: missing)"),
    ] {
        assert!(compile(&bad).fretb.is_none());
    }
}
