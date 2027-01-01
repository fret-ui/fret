use fret_tooling::{
    Source, {DocumentIndex, hover, plan_rename, standard_descriptor_catalog},
};
use fret_tooling::{
    catalog::TagScope,
    semantic::{Projection, RenameError, SymbolSite},
};

const URI: &str = "main.fret";

#[test]
fn symbol_site_only_accepts_positions_in_the_index() {
    let index = DocumentIndex::new(URI, "@fret(1)\nexport component Main() {}\n");
    let site = SymbolSite::new(&index, 0).unwrap();
    assert_eq!(site.symbol().name(), "Main");
    assert!(SymbolSite::new(&index, index.symbols().len()).is_none());
}

#[test]
fn composition_rename_preserves_the_other_side_of_each_shorthand() {
    let leaf = r#"@fret(1)
export component Leaf() {
    event edit(value: Int)
    row as export part trigger: Skin<Paint> {
        slot header(title: "title") { text("default") }
    }
}
"#;
    let wrapper = r#"@fret(1)
import "./leaf.fret" as ui
component Wrapper() {
    ui::Leaf() {
        export part { trigger }
        export on { edit }
        export slot { header }
    }
}
export component Main() {
    Wrapper() {
        on edit => { }
        override part trigger { opacity: 0.5 }
        fill header(title: caption) { text(caption) }
    }
}
"#;
    let leaf_index = DocumentIndex::new("leaf.fret", leaf);
    let wrapper_index = DocumentIndex::new(URI, wrapper);
    for index in [&leaf_index, &wrapper_index] {
        assert!(index.parse().is_ok(), "{:?}", index.parse().diagnostics());
    }
    let projections = [
        Projection::new(&leaf_index, Default::default()),
        Projection::new(
            &wrapper_index,
            [("./leaf.fret".into(), "leaf.fret".into())].into(),
        ),
    ];
    for (index, site, name, expansion, caller) in [
        (
            &leaf_index,
            "trigger",
            "button",
            "trigger = button",
            "part trigger {",
        ),
        (
            &wrapper_index,
            "trigger",
            "button",
            "button = trigger",
            "part button {",
        ),
        (&leaf_index, "edit", "change", "edit = change", "on edit =>"),
        (
            &wrapper_index,
            "edit",
            "change",
            "change = edit",
            "on change =>",
        ),
        (
            &leaf_index,
            "header",
            "titlebar",
            "header = titlebar",
            "fill header(",
        ),
        (
            &wrapper_index,
            "header(title",
            "titlebar",
            "titlebar = header",
            "fill titlebar(",
        ),
        (
            &leaf_index,
            "title:",
            "label",
            "export slot { header }",
            "fill header(label: caption)",
        ),
    ] {
        let edits = plan_rename(
            &projections,
            index.uri(),
            index.revision(),
            index.position(index.source().find(site).unwrap()).unwrap(),
            name,
        )
        .unwrap_or_else(|error| panic!("{} {site}: {error}", index.uri()));
        let changes = edits.iter().find(|doc| doc.document() == URI).unwrap();
        let updated = Source::new(URI, wrapper)
            .apply(changes.revision(), changes.edits())
            .unwrap();
        assert!(
            updated.text().contains(expansion),
            "{site}: {}",
            updated.text()
        );
        assert!(
            updated.text().contains(caller),
            "{site}: {}",
            updated.text()
        );
    }
}

#[test]
fn forwarding_projection_includes_implicit_and_aliased_members() {
    let source = r#"@fret(1)
component Leaf() {
    event edit(value: Int)
    row as export part trigger: Skin<Paint> {
        slot header { text("fallback") }
        slot { text("default") }
    }
}
export component Wrapper() {
    Leaf() {
        export part { trigger }
        export on { change = edit }
        fill header => slot titlebar
        fill => slot
    }
}
"#;
    let mut schema = fret_tooling::ProjectSchema::new(&[]).unwrap();
    schema.add_source(URI, source).unwrap();
    let report: serde_json::Value = serde_json::from_str(&schema.to_json().unwrap()).unwrap();
    let wrapper = report["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "Wrapper")
        .unwrap();
    assert_eq!(wrapper["parts"], serde_json::json!(["trigger"]));
    assert_eq!(wrapper["slots"], serde_json::json!(["", "titlebar"]));
    assert_eq!(wrapper["events"][0]["name"], "change");
    assert_eq!(
        wrapper["events"][0]["payload"],
        report["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == "Leaf")
            .unwrap()["events"][0]["payload"]
    );
}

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
    let projection = Projection::new(&index, Default::default());
    let position = index
        .position(text.find("{row.name}").unwrap() + 2)
        .unwrap();
    let plan = plan_rename(&[projection], URI, index.revision(), position, "item").unwrap();
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].edits().len(), 3);
    let source = Source::new(URI, text);
    assert_eq!(
        source
            .apply(source.version(), plan[0].edits())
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
    let projection = Projection::new(&index, Default::default());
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

#[test]
fn wrapper_forwarding_handles_cross_module_types_defaults_and_wrong_symbol_capture() {
    let child = r#"@fret(1)
export enum Tone { Primary, Secondary }
const secret_default: String = "internal"
export component Child(
    tone: Tone = Tone::Primary,
    hidden: String = secret_default,
    label: String = "ok",
) {
    text(f"{label}-{hidden}")
}
"#;
    let inner = DocumentIndex::new("child.fret", child);
    let compile = |main: &str| {
        let mut files = fret_compiler::MemoryPackageFs::new();
        files.insert_text(
            "fret.toml",
            "[package]\nname='demo'\nrole='app'\nversion='1.0.0'\nentry='src/main.fret'\n",
        );
        files.insert_text("src/main.fret", main);
        files.insert_text("src/child.fret", child);
        fret_compiler::compile_package(&files, "", None, &Default::default())
    };

    // 1. Unimported nominal type + private default + local same-named enum must NOT be copied verbatim or captured.
    let unimported = r#"@fret(1)
import { Child } from "./child.fret"
enum Tone { Unrelated }
export component Wrapper(tone: Tone) {
    Child()
}
"#;
    let doc = DocumentIndex::new(URI, unimported);
    let edit = doc
        .wrapper_forwarding_edit(unimported.find("Child(").unwrap(), |_, path| {
            (path == "./child.fret").then_some(&inner)
        })
        .unwrap();
    let rewritten = Source::new(URI, unimported)
        .apply(Source::new(URI, unimported).version(), &[edit])
        .unwrap();
    assert!(
        rewritten.text().contains("label: String = \"ok\""),
        "{}",
        rewritten.text()
    );
    assert!(
        rewritten.text().contains("label: label"),
        "{}",
        rewritten.text()
    );
    assert!(
        !rewritten.text().contains("tone: tone"),
        "{}",
        rewritten.text()
    );
    assert!(
        !rewritten.text().contains("secret_default"),
        "{}",
        rewritten.text()
    );
    assert!(
        compile(rewritten.text()).diagnostics.is_empty(),
        "{:?}",
        compile(rewritten.text()).diagnostics
    );

    // 2. Namespace import qualifies cross-module nominal type and enum variant cleanly.
    let namespaced = r#"@fret(1)
import "./child.fret" as ui
export component Wrapper() {
    ui::Child()
}
"#;
    let doc = DocumentIndex::new(URI, namespaced);
    let edit = doc
        .wrapper_forwarding_edit(namespaced.find("ui::Child(").unwrap(), |_, path| {
            (path == "./child.fret").then_some(&inner)
        })
        .unwrap();
    let rewritten = Source::new(URI, namespaced)
        .apply(Source::new(URI, namespaced).version(), &[edit])
        .unwrap();
    assert!(
        rewritten
            .text()
            .contains("tone: ui::Tone = ui::Tone::Primary"),
        "{}",
        rewritten.text()
    );
    assert!(
        rewritten.text().contains("tone: tone"),
        "{}",
        rewritten.text()
    );
    assert!(
        !rewritten.text().contains("secret_default"),
        "{}",
        rewritten.text()
    );
    assert!(
        compile(rewritten.text()).diagnostics.is_empty(),
        "{:?}",
        compile(rewritten.text()).diagnostics
    );

    // 3. Aliased import rewrites nominal type and enum variant to local alias.
    let aliased = r#"@fret(1)
import { Child, Tone as AppTone } from "./child.fret"
export component Wrapper() {
    Child()
}
"#;
    let doc = DocumentIndex::new(URI, aliased);
    let edit = doc
        .wrapper_forwarding_edit(aliased.find("Child(").unwrap(), |_, path| {
            (path == "./child.fret").then_some(&inner)
        })
        .unwrap();
    let rewritten = Source::new(URI, aliased)
        .apply(Source::new(URI, aliased).version(), &[edit])
        .unwrap();
    assert!(
        rewritten
            .text()
            .contains("tone: AppTone = AppTone::Primary"),
        "{}",
        rewritten.text()
    );
    assert!(
        compile(rewritten.text()).diagnostics.is_empty(),
        "{:?}",
        compile(rewritten.text()).diagnostics
    );
}

#[test]
fn wrapper_forwarding_preserves_default_dependency_order_and_avoids_local_shadowing() {
    let compile = |main: &str| {
        let mut files = fret_compiler::MemoryPackageFs::new();
        files.insert_text(
            "fret.toml",
            "[package]\nname='demo'\nrole='app'\nversion='1.0.0'\nentry='src/main.fret'\n",
        );
        files.insert_text("src/main.fret", main);
        fret_compiler::compile_package(&files, "", None, &Default::default())
    };

    // A-P1-3: newly added `second: String = first` must appear AFTER `first` and BEFORE `...root`.
    let ordering = r#"@fret(1)
component Child(first: String, second: String = first, ...root: Props<Layout>) {
    col(...root) { text(f"{first}-{second}") }
}
export component Wrapper(first: String, ...root: Props<Layout>) {
    Child(...root)
}
"#;
    let doc = DocumentIndex::new(URI, ordering);
    let edit = doc
        .wrapper_forwarding_edit(ordering.rfind("Child(").unwrap(), |_, _| None)
        .unwrap();
    let rewritten = Source::new(URI, ordering)
        .apply(Source::new(URI, ordering).version(), &[edit])
        .unwrap();
    let text = rewritten.text();
    let header_line = text
        .lines()
        .find(|line| line.contains("export component Wrapper("))
        .unwrap();
    let first_idx = header_line.find("first: String").unwrap();
    let second_idx = header_line.find("second: String = first").unwrap();
    let root_idx = header_line.find("...root").unwrap();
    assert!(
        first_idx < second_idx && second_idx < root_idx,
        "{header_line}"
    );
    assert!(
        compile(text).diagnostics.is_empty(),
        "{:?}",
        compile(text).diagnostics
    );

    // A-P1-4: shadowed `let`, `for`, and `fill` bindings at call site use collision-free param names.
    let shadowed = r#"@fret(1)
component Panel() {
    row { slot header(title: "hdr") }
}
component Child(label: String, item: String, title: String, note: String = label) {
    text(f"{label}-{item}-{title}-{note}")
}
export component Wrapper(rows: List<String>) {
    let label = "local"
    col {
        for item in rows key item {
            Panel() {
                fill header(title: title) {
                    Child()
                }
            }
        }
    }
}
"#;
    let doc = DocumentIndex::new(URI, shadowed);
    let edit = doc
        .wrapper_forwarding_edit(shadowed.rfind("Child(").unwrap(), |_, _| None)
        .unwrap();
    let rewritten = Source::new(URI, shadowed)
        .apply(Source::new(URI, shadowed).version(), &[edit])
        .unwrap();
    let text = rewritten.text();
    for snippet in [
        "child_label: String",
        "child_item: String",
        "child_title: String",
        "note: String = child_label",
        "label: child_label",
        "item: child_item",
        "title: child_title",
        "note: note",
    ] {
        assert!(text.contains(snippet), "missing {snippet} in:\n{text}");
    }
    assert!(
        compile(text).diagnostics.is_empty(),
        "{:?}",
        compile(text).diagnostics
    );
    let doc_after = DocumentIndex::new(URI, text);
    assert!(
        doc_after
            .wrapper_forwarding_edit(text.rfind("Child(").unwrap(), |_, _| None)
            .is_none()
    );
}

#[test]
fn wrapper_forwarding_handles_part_collisions_private_mappings_and_semicolon_calls() {
    let compile = |main: &str| {
        let mut files = fret_compiler::MemoryPackageFs::new();
        files.insert_text(
            "fret.toml",
            "[package]\nname='demo'\nrole='app'\nversion='1.0.0'\nentry='src/main.fret'\n",
        );
        files.insert_text("src/main.fret", main);
        fret_compiler::compile_package(&files, "", None, &Default::default())
    };

    // A-P1-5 + A-P2-25 + A-P2-26:
    // - Ancestor skin writes Layout on `caption` while Child's `caption` only grants Paint -> alias `caption`!
    // - Existing private part `surface` in Wrapper -> alias `surface`!
    // - Private mapping `as part local = badge` must NOT suppress exporting `badge`!
    // - Trailing semicolon on bodiless call `Child() ...;` must place `{ ... }` BEFORE `;`!
    let source = r#"@fret(1)
skin WideCaption {
    part caption { w: 120dp }
}
component Child() {
    col as export part surface: Skin<Paint> {
        text("a") as export part caption: Skin<Paint>
        text("b") as export part badge: Skin<Paint>
    }
}
export component Wrapper() {
    col(skin: WideCaption) as part surface {
        Child() as part local = badge;
    }
}
"#;
    let doc = DocumentIndex::new(URI, source);
    let edit = doc
        .wrapper_forwarding_edit(source.rfind("Child(").unwrap(), |_, _| None)
        .unwrap();
    let rewritten = Source::new(URI, source)
        .apply(Source::new(URI, source).version(), &[edit])
        .unwrap();
    let text = rewritten.text();
    for snippet in [
        "export part child_surface = surface",
        "export part child_caption = caption",
        "export part badge = badge",
    ] {
        assert!(text.contains(snippet), "missing {snippet} in:\n{text}");
    }
    assert!(
        !text.contains("; {"),
        "block must be inserted before semicolon:\n{text}"
    );
    assert!(
        compile(text).diagnostics.is_empty(),
        "{:?}",
        compile(text).diagnostics
    );
    let doc_after = DocumentIndex::new(URI, text);
    assert!(
        doc_after
            .wrapper_forwarding_edit(text.rfind("Child(").unwrap(), |_, _| None)
            .is_none(),
        "forwarding edit must be idempotent:\n{text}"
    );
}

#[test]
fn bus_members_resolve_and_rename_only_within_their_owner() {
    let source = r#"@fret(1)
export(package) bus Table { extern value: Int; action clear() }
export(package) bus Filter { extern value: Int; action clear() }
component Local() { text(f"{Table::value} {Filter::value}") }
"#;
    let caller = r#"@fret(1)
import "./buses.fret" as model
import { Table as Rows, Filter } from "./buses.fret"
component Main() {
    col {
        text(f"{model::Table::value} {Rows::value} {Filter::value} {model::Filter::value}")
        slider(value <=> Rows::value)
        row { on press => emit model::Table::clear() }
        row { on press => emit Filter::clear() }
    }
}
"#;
    let buses = DocumentIndex::new("buses.fret", source);
    let main = DocumentIndex::new(URI, caller);
    let projections = [
        Projection::new(&buses, Default::default()),
        Projection::new(&main, [("./buses.fret".into(), "buses.fret".into())].into()),
    ];
    for index in [&buses, &main] {
        assert!(index.parse().is_ok(), "{:?}", index.parse().diagnostics());
    }
    for (member, replacement, count) in [("value", "rows", 4), ("clear", "reset", 1)] {
        let mut hits = 0;
        for index in [&buses, &main] {
            for reference in index
                .references()
                .iter()
                .filter(|r| r.name == member && r.qualifier.is_some())
            {
                let (site, _) = index
                    .resolve_reference(reference, |_, _| Some(&buses))
                    .unwrap()
                    .unwrap();
                let filter = reference.qualifier.as_ref().unwrap().ends_with("Filter");
                let expected = if filter {
                    source.match_indices(member).nth(1).unwrap().0
                } else {
                    source.find(member).unwrap()
                };
                assert_eq!(site.index().uri(), buses.uri());
                assert_eq!(site.symbol().span().bytes.start, expected);
                hits += usize::from(!filter);
            }
        }
        assert_eq!(hits, count);
        let origin = caller.find(&format!("Table::{member}")).unwrap() + "Table::".len();
        let edits = plan_rename(
            &projections,
            URI,
            main.revision(),
            main.position(origin).unwrap(),
            replacement,
        )
        .unwrap();
        assert_eq!(edits.len(), 2);
        for doc in edits {
            let original = if doc.document() == URI {
                caller
            } else {
                source
            };
            let updated = Source::new(doc.document(), original)
                .apply(doc.revision(), doc.edits())
                .unwrap();
            let mut expected = original
                .replace(
                    &format!("Table::{member}"),
                    &format!("Table::{replacement}"),
                )
                .replace(&format!("Rows::{member}"), &format!("Rows::{replacement}"));
            if doc.document() != URI {
                expected = expected.replacen(member, replacement, 1);
            }
            assert_eq!(updated.text(), expected);
        }
    }
}

#[test]
fn explicit_delegation_keeps_inner_and_outer_field_renames_independent() {
    let source = r#"@fret(1)
component Leaf() { slot body(value: 1) }
component Wrapper() { Leaf() { fill body(value: v) => slot editor(count: v) } }
component Main() { Wrapper() { fill editor(count: item) { text(f"{item}") } } }
"#;
    let index = DocumentIndex::new(URI, source);
    let projections = [Projection::new(&index, Default::default())];
    for field in ["value", "count"] {
        let position = index.position(source.rfind(field).unwrap()).unwrap();
        let edits = plan_rename(&projections, URI, index.revision(), position, "amount").unwrap();
        let updated = Source::new(URI, source)
            .apply(index.revision(), edits[0].edits())
            .unwrap();
        assert_eq!(updated.text(), source.replace(field, "amount"));
    }
}
