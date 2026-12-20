use fret_tooling::{
    Source, {DocumentIndex, hover, plan_rename, standard_descriptor_catalog},
};
use fret_tooling::{
    catalog::TagScope,
    semantic::{Projection, RenameError},
};

const URI: &str = "main.fret";

#[test]
fn rename_tracks_lexical_fields_and_ignores_strings_and_comments() {
    let text = r##"@fret(1)
extern rows: List<Any>
state row: String = "outer"
component Main() {
    text(row)
    for row in rows key row.id {
        // row.name refers to a record field.
        text(f"{row.name}")
        text(r#"{row.name}"#)
    }
}
"##;
    let index = DocumentIndex::new(URI, text);
    let projection = Projection {
        index: &index,
        imports: Default::default(),
    };
    let position = index
        .position(text.find("{row.name}").unwrap() + 2)
        .unwrap();
    let plan = plan_rename(&[projection], URI, index.revision(), position, "item").unwrap();
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].edits.len(), 3);
    let source = Source::new(URI, text);
    assert_eq!(
        source
            .apply(source.version(), &plan[0].edits)
            .unwrap()
            .text(),
        text.replace("for row", "for item")
            .replace("key row.id", "key item.id")
            .replacen("f\"{row.name}", "f\"{item.name}", 1)
    );
}

#[test]
fn reserved_query_roots_cannot_be_authored_by_rename() {
    let text = "@fret(1)\ntokens Spacing as spacing { gap: Length = 12px }\ncomponent Main() { row(gap: $spacing.gap) }\n";
    let index = DocumentIndex::new(URI, text);
    let projection = Projection {
        index: &index,
        imports: Default::default(),
    };
    let position = index.position(text.find("$spacing").unwrap() + 1).unwrap();
    for reserved in ["env", "view"] {
        assert!(
            matches!(plan_rename(std::slice::from_ref(&projection), URI, index.revision(), position, reserved), Err(RenameError::InvalidName(name)) if name == reserved)
        );
    }
}

#[test]
fn hover_treats_nested_comments_as_trivia() {
    let text = "@fret(1)\ncomponent Main() { /* outer /* row */ */ row(opacity: 0.5) }\n";
    let index = DocumentIndex::new(URI, text);
    let catalog = standard_descriptor_catalog();
    let scope = TagScope::default();
    let hover = |byte| hover(&index, &catalog, &scope, index.position(byte).unwrap());
    assert!(hover(text.find("row").unwrap() + 1).is_none());
    assert!(hover(text.rfind("row").unwrap() + 1).is_some());
    assert!(hover(text.find("opacity:").unwrap() + 1).is_some());
}

#[test]
fn wrapper_forwarding_resolves_imports_preserves_aliases_and_is_idempotent() {
    let child = r#"@fret(1)
export component Field(label: String, active: Bool = false, count: Int = 0) {
    row as export part surface: Skin<Paint> {
        text(label) as export part caption: Skin<Typography>
    }
}"#;
    let wrapper = r#"@fret(1)
import { Field as Inner } from "./field.fret"
export component Wrapper(label: String) {
    Inner(active: true) { export part body = surface }
}
"#;
    let inner = DocumentIndex::new("field.fret", child);
    let edit = |text: &str| {
        let document = DocumentIndex::new(URI, text);
        document.wrapper_forwarding_edit(text.find("Inner(").unwrap(), |_, path| {
            (path == "./field.fret").then_some(&inner)
        })
    };
    let source = Source::new(URI, wrapper);
    let result = source
        .apply(source.version(), &[edit(wrapper).unwrap()])
        .unwrap();
    let text = result.text();
    for snippet in [
        "count: Int = 0",
        "count: count",
        "label: String",
        "label: label",
        "active: true",
        "export part body = surface",
        "export part caption = caption",
    ] {
        assert_eq!(text.matches(snippet).count(), 1, "{text}");
    }
    assert!(!text.contains("active: Bool") && !text.contains("surface = surface"));
    assert!(edit(text).is_none());
    let mut files = fret_compiler::MemoryPackageFs::new();
    files.insert_text(
        "fret.toml",
        "[package]\nname='demo'\nrole='app'\nversion='1.0.0'\nentry='src/main.fret'\n",
    );
    files.insert_text("src/main.fret", text);
    files.insert_text("src/field.fret", child);
    let output = fret_compiler::compile_package(&files, "", None, &Default::default());
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}
