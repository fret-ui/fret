use std::collections::BTreeMap;

use fret_tooling::{
    EditError, Position, Source, TextEdit,
    {
        catalog::{TagScope, load_descriptor_catalog_json, standard_descriptor_catalog},
        diagnostics::{SourceDiagnosticCode, projection_diagnostics, source_diagnostics},
        semantic::{
            CompletionKind, DocumentIndex, Projection, ReferenceKind, RenameError, SymbolKind,
            complete, hover, hover_projection, plan_rename, plan_rename_with_catalog,
        },
    },
};

fn scrubber() -> fret_data::schema::DescriptorCatalog {
    load_descriptor_catalog_json(include_str!("../fixtures/scrubber.json")).unwrap()
}

fn at(index: &DocumentIndex, text: &str) -> Position {
    index.position(index.source().find(text).unwrap()).unwrap()
}

fn projection(index: &DocumentIndex) -> Projection<'_> {
    Projection::new(index, BTreeMap::new())
}

#[test]
fn completes_the_header_and_typed_layout_values() {
    let catalog = standard_descriptor_catalog();
    let scope = TagScope::default();
    for (marked, expected) in [
        ("|", &["@fret(1)"][..]),
        ("@|", &["@fret(1)"]),
        ("@fr|", &["@fret(1)"]),
        ("/* leading trivia */\n\u{0009}@fr|", &["@fret(1)"]),
        (
            "@fret(1)\ncomponent Main() { row(w: .fi|) }",
            &[".fill", ".fit"],
        ),
        (
            "@fret(1)\ncomponent Main() { row(display: .co|) }",
            &[".contents"],
        ),
        (
            "@fret(1)\ncomponent Main() { row(align_x: .space_b|) }",
            &[".space_between"],
        ),
        ("@fret(1)\ncomponent Main() { flow(dir: .r|) }", &[".row"]),
        ("@fret(1)\ncomponent Main() { row(dir: .|) }", &[]),
        ("@fret(1)\ncomponent Main() { row(fit: .|) }", &[]),
        ("@fret(1)\ncomponent Main() { row(w: |(1dp)) }", &[]),
        ("@fret(1)\nskin S { display: .| }", &[".auto", ".none"]),
        (
            "@fret(1)\ncomponent Main() { scroll_view(overflow: .sc|) }",
            &[".scroll"],
        ),
    ] {
        let text = marked.replacen('|', "", 1);
        let index = DocumentIndex::new("complete.fret", &text);
        let position = index.position(marked.find('|').unwrap()).unwrap();
        let items = complete(&index, &catalog, &scope, position);
        assert_eq!(
            items.iter().map(|item| item.label()).collect::<Vec<_>>(),
            expected,
            "{marked}"
        );
    }

    let index = DocumentIndex::new(
        "complete.fret",
        "@fret(1)\ncomponent Card(w: String) { row() }\ncomponent Main() { Card(w: .fi) }",
    );
    let cursor = index.source().find(".fi").unwrap() + ".fi".len();
    assert!(
        index
            .header_or_value_completions(cursor, &catalog, &scope)
            .is_none()
    );
}

#[test]
fn scroll_query_completions_follow_intrinsic_capabilities() {
    use fret_compiler::contract::AuthoringSchema;
    let catalog = standard_descriptor_catalog();
    let scope = TagScope::default();
    for prop in AuthoringSchema::INTRINSICS.iter().filter(|p| p.is_common()) {
        let source = format!(
            "@fret(1)\nexport component Main() {{ frame({}: scroll.) }}",
            prop.as_str()
        );
        let index = DocumentIndex::new("feedback.fret", &source);
        let cursor = index
            .position(source.find("scroll.").unwrap() + "scroll.".len())
            .unwrap();
        let items = complete(&index, &catalog, &scope, cursor);
        assert_eq!(
            items.iter().any(|item| item.label() == "scroll.progress_y"),
            prop.allows_scroll_progress(),
            "{}",
            prop.as_str()
        );
    }
}

#[test]
fn scroll_feedback_and_flip_reuse_the_authoring_contract() {
    assert!(
        fret_syntax::parse(
            "@fret(1)\nexport component Main() { stack(@scroll_scope, isolation: .isolate) }\n"
        )
        .diagnostics()
        .is_empty()
    );
    assert!(
        !fret_syntax::parse(
            "@fret(1)\nexport component Main() { frame { @flip(duration: 160ms) } }\n"
        )
        .diagnostics()
        .is_empty()
    );
    let catalog = standard_descriptor_catalog();
    let scope = TagScope::default();
    for (body, expected) in [
        (
            "stack @scroll_scope { frame(opacity: scroll.|) }",
            &[
                "scroll.can_scroll_x",
                "scroll.can_scroll_y",
                "scroll.progress_x",
                "scroll.progress_y",
            ][..],
        ),
        (
            "stack(@scroll_s|cope, isolation: .isolate)",
            &["@scroll_scope"],
        ),
        (
            "frame @flip(duration: 160ms, curve: .|)",
            &[".linear", ".ease", ".ease_in", ".ease_out", ".ease_in_out"],
        ),
        (
            "frame(transform: { scale: scroll.| })",
            &["scroll.progress_x"],
        ),
        (
            "frame @material(m, params: { phase: scroll.| })",
            &["scroll.progress_y"],
        ),
        ("stack @scroll_s|", &["@scroll_scope"]),
        ("frame @fl|(duration: 160ms)", &["@flip"]),
        ("frame @flip(|)", &["curve", "duration", "key", "mode"]),
        (
            "frame @flip(duration: 160ms, mode: .|)",
            &[".redraw", ".scale"],
        ),
        ("scroll_view(scroll_b|)", &["scroll_bounce"]),
    ] {
        let marked = format!("@fret(1)\nexport component Main() {{ {body} }}\n");
        let source = marked.replacen('|', "", 1);
        let index = DocumentIndex::new("feedback.fret", &source);
        let cursor = index.position(marked.find('|').unwrap()).unwrap();
        let items = complete(&index, &catalog, &scope, cursor);
        for label in expected {
            assert!(
                items.iter().any(|item| item.label() == *label),
                "{body}: {label}"
            );
        }
    }

    for body in [
        "frame { @fl|(duration: 160ms) }",
        "frame(w: scroll.can_scroll_| ? 1dp : 2dp)",
        "frame(font_size: scroll.|)",
        "frame { when scroll.| { w: 10dp } }",
    ] {
        let marked = format!("@fret(1)\nexport component Main() {{ {body} }}\n");
        let source = marked.replace('|', "");
        let index = DocumentIndex::new("negative.fret", &source);
        let cursor = index.position(marked.find('|').unwrap()).unwrap();
        assert!(
            !complete(&index, &catalog, &scope, cursor)
                .iter()
                .any(|item| item.label() == "@flip" || item.label().starts_with("scroll.")),
            "{body}"
        );
    }
    let source = r#"@fret(1)
export component Main(){stack @scroll_scope {scroll_view(scroll_bounce:null)
frame(opacity:scroll.can_scroll_x || scroll.can_scroll_y ? 1.0 : 0.0) @flip(key:"selection",duration:160ms,curve:.ease_out,mode:.redraw)}}
"#;
    let formatted = fret_tooling::format_source(source).unwrap();
    assert!(fret_tooling::format_edits(&formatted).unwrap().is_empty());
    fret_data::parse_blueprint(&formatted)
        .unwrap()
        .compile(&[])
        .unwrap();
    let index = DocumentIndex::new("feedback.fret", &formatted);
    for (word, description) in [
        ("@scroll_scope", "skipping nested scopes and portals"),
        ("scroll_bounce", "max_overscroll: Length"),
        ("scroll.can_scroll_x", "Bool"),
        ("scroll.can_scroll_y", "Bool"),
        ("@flip", "component instance"),
        ("@flip", "default curve .ease_out"),
        ("@flip", "default mode .redraw"),
        ("scroll_bounce", "0.0001..=1000"),
        ("scroll_bounce", "0.0001..=16"),
        ("scroll_bounce", "0..=4096"),
        ("curve:", "Curve"),
    ] {
        let hover = hover(&index, &catalog, &scope, at(&index, word)).unwrap();
        assert!(
            hover.contents().contains(description),
            "{word}: {}",
            hover.contents()
        );
    }
}

#[test]
fn indexes_cst_symbols_and_utf16_ranges() {
    let source = concat!(
        "@fret(1)\r\n",
        "import \"./library.fret\" as library\r\n",
        "extern active: Bool\r\n",
        "action changed(Bool)\r\n",
        "tokens CardTokens as card_tokens { space { md: Length = 8px } }\r\n",
        "theme dim for CardTokens { space { md = 4px } }\r\n",
        "skin CardSkin { when .hover { opacity: 1.0 } }\r\n",
        "export component Card(title: String = \"标题🦊\") {\r\n",
        "  state count: Number = 0\r\n",
        "  computed total: Number = count + 1\r\n",
        "  row &root(skin: CardSkin, pad: $card_tokens.space.md) as export part face: Skin<Paint> {\r\n",
        "    on change(value) => emit changed(active)\r\n",
        "    text(f\"中文🦊 {title}\")\r\n",
        "    slot content\r\n",
        "  }\r\n",
        "}\r\n",
    );
    let index = DocumentIndex::new("card.fret", source);
    assert!(index.parse().is_ok(), "{:?}", index.parse().diagnostics());
    for (kind, name) in [
        (SymbolKind::Template, "Card"),
        (SymbolKind::ImportAlias, "library"),
        (SymbolKind::Extern, "active"),
        (SymbolKind::Action, "changed"),
        (SymbolKind::Param, "title"),
        (SymbolKind::State, "count"),
        (SymbolKind::Computed, "total"),
        (SymbolKind::Handle, "root"),
        (SymbolKind::PublicPart, "face"),
        (SymbolKind::Skin, "CardSkin"),
        (SymbolKind::TokenSchema, "CardTokens"),
        (SymbolKind::TokenAlias, "card_tokens"),
        (SymbolKind::Theme, "dim"),
        (SymbolKind::Token, "space.md"),
        (SymbolKind::Slot, "content"),
        (SymbolKind::Local, "value"),
    ] {
        assert!(
            index
                .symbols()
                .iter()
                .any(|symbol| symbol.kind() == kind && symbol.name() == name),
            "{kind:?} {name}"
        );
    }
    assert_eq!(index.imports()[0].path(), "./library.fret");
    let reference = index
        .references()
        .iter()
        .find(|reference| reference.name == "title")
        .unwrap();
    assert_eq!(
        reference.span.start.character,
        "    text(f\"中文🦊 {".encode_utf16().count()
    );
    assert_eq!(
        index.byte_offset(reference.span.start),
        Some(reference.span.bytes.start)
    );
    assert_eq!(
        index.byte_offset(Position {
            line: reference.span.start.line,
            character: reference.span.start.character - 3
        }),
        None
    );
    assert!(
        index
            .references()
            .iter()
            .any(|reference| reference.kind == ReferenceKind::Token
                && reference.name == "space.md")
    );
}

#[test]
fn incremental_index_matches_cold_parse_and_recovers_original_bytes() {
    let index = DocumentIndex::new(
        "a.fret",
        "@fret(1)\ncomponent Card() {\n  state count: Number = 10;\n  row(opacity: count)\n}\n",
    );
    let offset = index.source().find("10").unwrap();
    let edit = TextEdit::new(offset, offset + 2, "".into());
    assert_eq!(
        index.reparse("wrong-revision", &edit).unwrap_err(),
        EditError::Stale
    );
    let incremental = index.reparse(index.revision(), &edit).unwrap();
    let cold = DocumentIndex::new("a.fret", incremental.source());
    assert!(!incremental.parse().is_ok());
    assert_eq!(
        incremental.parse().root().green(),
        cold.parse().root().green()
    );
    assert_eq!(
        incremental.parse().diagnostics(),
        cold.parse().diagnostics()
    );
    assert_eq!(incremental.symbols(), cold.symbols());
    assert_eq!(incremental.references(), cold.references());
    assert_eq!(incremental.parse().lossless_print(), incremental.source());
    assert!(
        incremental
            .references()
            .iter()
            .any(|reference| reference.name == "count")
    );
}

#[test]
fn external_descriptor_drives_completion_hover_and_diagnostics() {
    let catalog = scrubber();
    let scope = TagScope::default().with_package("timeline".into());
    let text = "@fret(1)\ncomponent Demo() {\n  Scrubber &scrubber(visible: true) {\n    on visibility_change(_value) => emit changed(true)\n  }\n  row @visual_from(&scrubber, .hover) { when &scrubber.scrubbing { opacity: 0.5 } }\n}\n";
    let index = DocumentIndex::new("demo.fret", text);
    assert!(index.parse().is_ok(), "{:?}", index.parse().diagnostics());
    let completion = complete(&index, &catalog, &scope, at(&index, "visible:"));
    for (kind, label) in [
        (CompletionKind::Property, "visible"),
        (CompletionKind::Port, "visibility"),
        (CompletionKind::Event, "visibility_change"),
        (CompletionKind::Output, "scrubbing"),
        (CompletionKind::Directive, "visual_from"),
    ] {
        assert!(
            completion
                .iter()
                .any(|item| item.kind() == kind && item.label() == label),
            "{kind:?} {label}"
        );
    }
    let property = hover(&index, &catalog, &scope, at(&index, "visible:")).unwrap();
    assert!(property.contents().contains("Presence port visibility"));
    let output = hover(&index, &catalog, &scope, at(&index, "scrubbing")).unwrap();
    assert!(output.contents().contains("Output scrubbing"));
    assert!(source_diagnostics(&index, &catalog, &scope).is_empty());

    let invalid = DocumentIndex::new(
        "demo.fret",
        &text
            .replace("visible:", "visibl:")
            .replace(".scrubbing", ".scrubbng"),
    );
    let diagnostics = source_diagnostics(&invalid, &catalog, &scope);
    for code in [
        SourceDiagnosticCode::UnknownProperty,
        SourceDiagnosticCode::UnknownOutput,
    ] {
        let diagnostic = diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code() == code)
            .unwrap();
        assert_eq!(diagnostic.revision(), invalid.revision());
        assert!(diagnostic.code().as_str().starts_with("descriptor."));
        assert_eq!(diagnostic.fixes().len(), 1);
        let source = Source::new(invalid.uri(), invalid.source());
        let fix = &diagnostic.fixes()[0];
        let fixed = source.apply(fix.revision(), fix.edits()).unwrap();
        assert!(fret_syntax::parse(fixed.text()).is_ok());
    }
}

#[test]
fn completion_and_hover_work_on_damaged_documents_but_rename_does_not() {
    let catalog = scrubber();
    let scope = TagScope::default().with_package("timeline".into());
    let source = "@fret(1)\ncomponent Demo() {\n  state amount: Number = 1\n  Scrubber(visible: true, opacity: $\n";
    let index = DocumentIndex::new("demo.fret", source);
    assert!(!index.parse().is_ok());
    assert!(hover(&index, &catalog, &scope, at(&index, "visible:")).is_some());
    let position = index.position(source.len()).unwrap();
    let completion = complete(&index, &catalog, &scope, position);
    assert!(completion.iter().any(|item| item.label() == "amount"));
    assert!(completion.iter().any(|item| item.label() == "Scrubber"));
    assert!(
        source_diagnostics(&index, &catalog, &scope)
            .iter()
            .all(|diagnostic| matches!(diagnostic.code(), SourceDiagnosticCode::Syntax(_)))
    );
    assert!(matches!(
        plan_rename(
            &[projection(&index)],
            index.uri(),
            index.revision(),
            at(&index, "amount"),
            "value"
        ),
        Err(RenameError::Damaged(_))
    ));
}

#[test]
fn rename_only_cst_identifiers_and_respects_scope() {
    let text = "@fret(1)\ncomponent A() {\n  state count: Number = 1\n  text &root(f\"count {count}\") {\n    on change => set count = count + 1\n    // count\n  }\n}\ncomponent B() {\n  state count: Number = 2\n  row(opacity: count)\n}\n";
    let index = DocumentIndex::new("a.fret", text);
    assert!(index.parse().is_ok(), "{:?}", index.parse().diagnostics());
    let edits = plan_rename(
        &[projection(&index)],
        index.uri(),
        index.revision(),
        at(&index, "count:"),
        "quantity",
    )
    .unwrap();
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].edits().len(), 4);
    let source = Source::new(index.uri(), text);
    let changed = source.apply(index.revision(), edits[0].edits()).unwrap();
    assert!(changed.text().contains("f\"count {quantity}\""));
    assert!(changed.text().contains("// count"));
    assert!(changed.text().contains("state count: Number = 2"));
    assert!(changed.text().contains("set quantity = quantity + 1"));
    assert!(matches!(
        plan_rename(
            &[projection(&index)],
            index.uri(),
            index.revision(),
            at(&index, "count:"),
            "match"
        ),
        Err(RenameError::InvalidName(_))
    ));
}

#[test]
fn rename_export_across_alias_projections_and_reject_disagreement() {
    let definition = DocumentIndex::new("card.fret", "@fret(1)\nexport component Card() { box }\n");
    let other = DocumentIndex::new("other.fret", "@fret(1)\nexport component Card() { box }\n");
    let consumer = DocumentIndex::new(
        "app.fret",
        "@fret(1)\nimport \"./cards.fret\" as cards\ncomponent App() { cards::Card }\n@mod override cards::Card { part surface { opacity: 0.5 } }\n",
    );
    let mapped = Projection::new(
        &consumer,
        BTreeMap::from([("./cards.fret".into(), "card.fret".into())]),
    );
    let edits = plan_rename(
        &[projection(&definition), mapped.clone()],
        definition.uri(),
        definition.revision(),
        at(&definition, "Card"),
        "Panel",
    )
    .unwrap();
    assert_eq!(edits.len(), 2);
    assert_eq!(
        edits
            .iter()
            .find(|file| file.document() == "app.fret")
            .unwrap()
            .edits()
            .len(),
        2
    );
    let different = Projection::new(
        &consumer,
        BTreeMap::from([("./cards.fret".into(), "other.fret".into())]),
    );
    assert_eq!(
        plan_rename(
            &[
                projection(&definition),
                projection(&other),
                mapped,
                different
            ],
            definition.uri(),
            definition.revision(),
            at(&definition, "Card"),
            "Panel"
        ),
        Err(RenameError::Conflict)
    );
}

#[test]
fn package_only_symbols_follow_same_package_edges_and_selective_imports() {
    let library = DocumentIndex::new(
        "@example/ui/library.fret",
        "@fret(1)\nexport(package) type Restricted = String\nexport type Public = String\nexport type Omitted = String\n",
    );
    let barrel = DocumentIndex::new(
        "@example/ui/barrel.fret",
        "@fret(1)\nexport(package) { Restricted as Internal } from \"./library.fret\"\nexport { Public } from \"./library.fret\"\n",
    );
    let inside = DocumentIndex::new(
        "@example/ui/main.fret",
        "@fret(1)\nimport \"./barrel.fret\" as ui\n",
    );
    let outside = DocumentIndex::new(
        "@example/other/main.fret",
        "@fret(1)\nimport \"@example/ui/barrel.fret\" as ui\n",
    );
    let resolve = |_: &DocumentIndex, path: &str| match path {
        "./barrel.fret" | "@example/ui/barrel.fret" => Some(&barrel),
        "./library.fret" => Some(&library),
        _ => None,
    };
    for (document, expected) in [
        (&inside, vec!["ui::Internal", "ui::Public"]),
        (&outside, vec!["ui::Public"]),
    ] {
        let visible = document.imported_symbols(document.source().len(), resolve);
        assert_eq!(
            visible
                .iter()
                .map(|symbol| symbol.spelling.as_str())
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn selective_reexports_check_uniqueness_after_admitting_package_symbols() {
    let library = DocumentIndex::new(
        "@example/ui/library.fret",
        "@fret(1)\nexport(package) const restricted: Int = 1\n",
    );
    let aliases = DocumentIndex::new(
        "@example/ui/aliases.fret",
        "@fret(1)\nexport(package) { restricted as shared } from \"./library.fret\"\nexport theme shared for Palette {}\n",
    );
    let barrel = DocumentIndex::new(
        "@example/ui/barrel.fret",
        "@fret(1)\nexport { shared as leaked } from \"./aliases.fret\"\n",
    );
    let outside = DocumentIndex::new(
        "@example/other/main.fret",
        "@fret(1)\nimport \"@example/ui/barrel.fret\"\nimport { shared } from \"@example/ui/aliases.fret\"\n",
    );
    let resolve = |_: &DocumentIndex, path: &str| match path {
        "./library.fret" => Some(&library),
        "./aliases.fret" | "@example/ui/aliases.fret" => Some(&aliases),
        "@example/ui/barrel.fret" => Some(&barrel),
        _ => None,
    };

    let edge = &barrel.imports()[0];
    assert!(
        barrel
            .import_candidates(edge.span().bytes, resolve)
            .is_empty()
    );
    assert!(
        barrel
            .imported_item(edge.selection().unwrap()[0].span().bytes, resolve)
            .is_none()
    );

    let visible = outside.imported_symbols(outside.source().len(), resolve);
    assert_eq!(visible.len(), 1, "{visible:?}");
    assert_eq!(visible[0].spelling, "shared");
    assert_eq!(visible[0].declaration.symbol().kind(), SymbolKind::Theme);
}

#[test]
fn rename_public_part_updates_overrides_and_preserves_forwarding_aliases() {
    let library = DocumentIndex::new(
        "card.fret",
        "@fret(1)\nexport component Card() { row as export part button: Skin<Paint> }\n",
    );
    let consumer = DocumentIndex::new(
        "app.fret",
        "@fret(1)\nimport \"./card.fret\" as lib\ncomponent App() {\n  lib::Card as export part confirm = button {\n    override part button { opacity: 0.5 }\n    export part control = button\n  }\n}\n",
    );
    let mapped = Projection::new(
        &consumer,
        BTreeMap::from([("./card.fret".into(), "card.fret".into())]),
    );
    let edits = plan_rename(
        &[projection(&library), mapped],
        library.uri(),
        library.revision(),
        at(&library, "button"),
        "primary_action",
    )
    .unwrap();
    for (index, fragments) in [
        (&library, &["as export part primary_action:"][..]),
        (
            &consumer,
            &[
                "confirm = primary_action",
                "override part primary_action",
                "control = primary_action",
            ][..],
        ),
    ] {
        let plan = edits
            .iter()
            .find(|edit| edit.document() == index.uri())
            .unwrap();
        assert_eq!(plan.edits().len(), fragments.len());
        let result = Source::new(index.uri(), index.source())
            .apply(plan.revision(), plan.edits())
            .unwrap();
        for fragment in fragments {
            assert!(result.text().contains(fragment));
        }
    }
}

#[test]
fn rename_nominal_motion_and_theme_references_preserves_unrelated_strings() {
    let definition = DocumentIndex::new(
        "motion.fret",
        "@fret(1)\nexport keyframes pulse { to { opacity: 1 } }\nexport theme dark for Palette {}\n",
    );
    let barrel = DocumentIndex::new(
        "barrel.fret",
        "@fret(1)\nexport import \"./motion.fret\" as skin\n",
    );
    let text = r#"@fret(1)
import "./barrel.fret" as ui
enum State { Start, End }
component Main() {
    state phase: State = Start
    choreography flow(phase) {
        from Start -> End { &panel { play ui::skin::pulse duration: 100ms curve: .linear } }
    }
    box &panel @animation(track: "pulse", frames: ui::skin::pulse, duration: 100ms, curve: .linear) @theme(apply: [ui::skin::dark]) { text("ui::skin::dark") }
}
"#;
    let consumer = DocumentIndex::new("app.fret", text);
    let projections = [
        projection(&definition),
        Projection::new(
            &barrel,
            BTreeMap::from([("./motion.fret".into(), "motion.fret".into())]),
        ),
        Projection::new(
            &consumer,
            BTreeMap::from([("./barrel.fret".into(), "barrel.fret".into())]),
        ),
    ];
    for (old, new, expected) in [
        (
            "pulse",
            "appear",
            text.replace("ui::skin::pulse", "ui::skin::appear"),
        ),
        (
            "dark",
            "dim",
            text.replacen("ui::skin::dark", "ui::skin::dim", 1),
        ),
        (
            "skin",
            "motion",
            text.replace("ui::skin::p", "ui::motion::p").replacen(
                "ui::skin::dark",
                "ui::motion::dark",
                1,
            ),
        ),
    ] {
        let edits = plan_rename(
            &projections,
            consumer.uri(),
            consumer.revision(),
            at(&consumer, old),
            new,
        )
        .unwrap();
        assert_eq!(edits.len(), 2);
        let plan = edits
            .iter()
            .find(|plan| plan.document() == consumer.uri())
            .unwrap();
        let changed = Source::new(consumer.uri(), text)
            .apply(plan.revision(), plan.edits())
            .unwrap();
        assert_eq!(changed.text(), expected);
    }
}

#[test]
fn rename_updates_schema_keys_in_theme_and_qualified_queries() {
    let library = DocumentIndex::new(
        "palette.fret",
        "@fret(1)\nexport tokens Palette as ink { surface { \"base\": Color = #fff } }\n",
    );
    let text = r#"@fret(1)
import "./palette.fret" as colors
export theme dim for colors::Palette { surface { base = #123 } }
export component Main() {
    row(bg: $colors.surface.base)
    row(bg: $colors::ink.surface["base"])
}
"#;
    let main = DocumentIndex::new("main.fret", text);
    let projects = [
        projection(&library),
        Projection::new(
            &main,
            [("./palette.fret".into(), library.uri().into())].into(),
        ),
    ];
    let plans = plan_rename(
        &projects,
        library.uri(),
        library.revision(),
        at(&library, "\"base\""),
        "panel",
    )
    .unwrap();
    assert_eq!(plans.len(), 2);
    let plan = plans
        .iter()
        .find(|plan| plan.document() == main.uri())
        .unwrap();
    let output = Source::new(main.uri(), text)
        .apply(plan.revision(), plan.edits())
        .unwrap();
    assert_eq!(output.text(), text.replace("base", "panel"));
}

#[test]
fn fill_bindings_shadow_outer_values_and_rename_in_lexical_scope() {
    let source = "@fret(1)\ncomponent Grid() { slot cell(row: 0) }\ncomponent Demo() {\n  state row: Int = 1\n  Grid { fill cell(row) { row(opacity: row) } }\n  Grid { fill cell(row: using) { row(opacity: using) } }\n  Grid { fill cell(row: row) { row(opacity: row) } }\n  row(opacity: row)\n}\n";
    let index = DocumentIndex::new("slots.fret", source);
    assert!(index.parse().is_ok(), "{:?}", index.parse().diagnostics());
    let slots: Vec<_> = index
        .symbols()
        .iter()
        .filter(|symbol| symbol.kind() == SymbolKind::SlotBinding)
        .map(|symbol| symbol.name())
        .collect();
    assert_eq!(slots, ["row", "using", "row"]);
    let plans = plan_rename(
        &[projection(&index)],
        index.uri(),
        index.revision(),
        at(&index, "row: Int"),
        "key",
    )
    .unwrap();
    assert_eq!(plans[0].edits().len(), 2);
    let changed = Source::new(index.uri(), source)
        .apply(index.revision(), plans[0].edits())
        .unwrap();
    assert_eq!(
        changed.text(),
        source
            .replace("state row:", "state key:")
            .replace("  row(opacity: row)\n}", "  row(opacity: key)\n}")
    );
    let alias = index
        .symbols()
        .iter()
        .find(|symbol| symbol.kind() == SymbolKind::SlotBinding && symbol.name() == "using")
        .unwrap();
    let plans = plan_rename(
        &[projection(&index)],
        index.uri(),
        index.revision(),
        alias.span().start,
        "local",
    )
    .unwrap();
    let renamed = Source::new(index.uri(), source)
        .apply(index.revision(), plans[0].edits())
        .unwrap();
    assert_eq!(renamed.text(), source.replace("using", "local"));
    assert!(
        DocumentIndex::new(index.uri(), renamed.text())
            .parse()
            .is_ok()
    );

    let unresolved = DocumentIndex::new(
        index.uri(),
        "@fret(1)\ncomponent Demo() { Missing { fill cell(other: row) { row(opacity: row) } } }\n",
    );
    let offset = unresolved.source().rfind("row").unwrap();
    assert_eq!(
        plan_rename(
            &[projection(&unresolved)],
            unresolved.uri(),
            unresolved.revision(),
            unresolved.position(offset).unwrap(),
            "local"
        ),
        Err(RenameError::Unsupported(SymbolKind::SlotBinding))
    );
}

#[test]
fn contextual_value_names_are_valid_rename_targets() {
    let index = DocumentIndex::new(
        "value.fret",
        "@fret(1)\ncomponent Card() { state count: Int = 1; row(opacity: count) }\n",
    );
    for name in ["key", "using"] {
        let edits = plan_rename(
            &[projection(&index)],
            index.uri(),
            index.revision(),
            at(&index, "count:"),
            name,
        )
        .unwrap();
        assert_eq!(edits[0].edits().len(), 2);
    }
}

#[test]
fn component_and_descriptor_collisions_are_reported_without_a_call_site() {
    let catalog = scrubber();
    let scope = TagScope::default().with_package("timeline".into());
    let index = DocumentIndex::new("controls.fret", "@fret(1)\ncomponent Scrubber() {}\n");
    let diagnostic = source_diagnostics(&index, &catalog, &scope).pop().unwrap();
    assert_eq!(diagnostic.code(), SourceDiagnosticCode::AmbiguousTag);
    assert!(diagnostic.message().contains("timeline::Scrubber"));
    assert_eq!(
        hover(&index, &catalog, &scope, at(&index, "Scrubber"))
            .unwrap()
            .contents(),
        diagnostic.message()
    );
    let index = DocumentIndex::new("controls.fret", "@fret(1)\ncomponent Card() {}\n");
    assert_eq!(
        plan_rename_with_catalog(
            &[projection(&index)],
            &catalog,
            &[scope],
            index.uri(),
            index.revision(),
            at(&index, "Card"),
            "Scrubber"
        ),
        Err(RenameError::Conflict)
    );
}

#[test]
fn projected_collisions_point_to_imports_and_foreign_candidate_revisions() {
    let catalog = scrubber();
    let lib = DocumentIndex::new(
        "library/card.fret",
        "@fret(1)\nexport component Scrubber() {}\n",
    );
    let app = DocumentIndex::new(
        "app.fret",
        "@fret(1)\nimport \"library/card.fret\"\nimport \"timeline/ui.fret\"\ncomponent Demo() { Scrubber }\n",
    );
    let app_projection = Projection::new(&app, [(lib.uri().into(), lib.uri().into())].into());
    let scope = TagScope::default().with_imports(vec!["timeline".into()]);
    let diagnostics =
        projection_diagnostics(&app_projection, &[projection(&lib)], &catalog, &scope);
    let diagnostic = diagnostics
        .iter()
        .find(|item| item.code() == SourceDiagnosticCode::AmbiguousTag)
        .unwrap();
    let location_text = |location: &fret_tooling::semantic::Location| {
        let index = if location.uri() == app.uri() {
            &app
        } else {
            &lib
        };
        assert_eq!(location.revision(), index.revision());
        &index.source()[location.span().bytes.start..location.span().bytes.end]
    };
    let related: Vec<_> = diagnostic.related().iter().map(location_text).collect();
    assert_eq!(
        related,
        ["\"library/card.fret\"", "\"timeline/ui.fret\"", "Scrubber"]
    );
    assert_eq!(
        hover_projection(
            &app_projection,
            &[projection(&lib)],
            &catalog,
            &scope,
            at(&app, "Scrubber")
        )
        .unwrap()
        .contents(),
        diagnostic.message()
    );

    let lib = DocumentIndex::new(
        "library/card.fret",
        "@fret(1)\nexport component Card() {}\n",
    );
    let timeline = DocumentIndex::new("timeline/ui.fret", "@fret(1)\n");
    let mut app_projection = app_projection;
    app_projection.resolve_import(timeline.uri().into(), timeline.uri().into());
    assert_eq!(
        plan_rename_with_catalog(
            &[app_projection, projection(&lib), projection(&timeline)],
            &catalog,
            &[scope, TagScope::default(), TagScope::default()],
            lib.uri(),
            lib.revision(),
            at(&lib, "Card"),
            "Scrubber"
        ),
        Err(RenameError::Conflict)
    );
}

#[test]
fn ambiguous_descriptor_imports_point_to_the_host_resolved_paths() {
    let catalog = scrubber();
    let mut alternate = catalog.get("timeline", "Scrubber").unwrap().clone();
    alternate.package = "second".into();
    let mut other = fret_data::schema::DescriptorCatalog::default();
    other.register(alternate).unwrap();
    let catalog = fret_tooling::merge_descriptor_catalogs([&catalog, &other]).unwrap();
    let scope = TagScope::default()
        .with_imports(vec!["timeline".into(), "second".into()])
        .with_import_packages(
            [
                ("ui/card.fret".into(), "timeline".into()),
                ("components/detail.fret".into(), "second".into()),
            ]
            .into(),
        );
    let index = DocumentIndex::new(
        "app.fret",
        "@fret(1)\nimport \"ui/card.fret\"\nimport \"components/detail.fret\"\ncomponent Demo() { Scrubber }\n",
    );
    let diagnostic = source_diagnostics(&index, &catalog, &scope).pop().unwrap();
    assert_eq!(diagnostic.code(), SourceDiagnosticCode::AmbiguousTag);
    assert_eq!(diagnostic.related().len(), 2);
    for (location, import) in diagnostic.related().iter().zip(index.imports()) {
        assert_eq!(location.uri(), index.uri());
        assert_eq!(location.revision(), index.revision());
        assert_eq!(location.span(), import.span());
    }
}

#[test]
fn part_typo_fixes_respect_control_cardinality_placement_and_duplicates() {
    let catalog = scrubber();
    let scope = TagScope::default().with_package("timeline".into());
    for (body, fixes) in [
        ("Scrubber { box as part track; box as part trak }", 0),
        ("Scrubber { Scrubber as part trak {} }", 0),
        ("Scrubber { box as part trak as part marker }", 0),
        (
            "Scrubber { box as part track; Scrubber { box as part trak } }",
            1,
        ),
    ] {
        let index = DocumentIndex::new(
            "parts.fret",
            &format!("@fret(1)\ncomponent Demo() {{ {body} }}\n"),
        );
        assert!(
            index.parse().is_ok(),
            "{body}: {:?}",
            index.parse().diagnostics()
        );
        let diagnostic = source_diagnostics(&index, &catalog, &scope)
            .into_iter()
            .find(|item| item.code() == SourceDiagnosticCode::UnknownPart)
            .unwrap_or_else(|| panic!("missing part diagnostic: {body}"));
        assert_eq!(diagnostic.fixes().len(), fixes, "{body}");
    }
}

#[test]
fn incremental_rejection_and_parity_cover_utf16_recovery_and_import_edges() {
    let source = "@fret(1)\r\nimport \"./library.fret\" as lib\r\nexport component Card() {\r\n  text(\"🦊\", opacity: 1)\r\n}\r\n";
    let mut index = DocumentIndex::new("incremental.fret", source);
    let emoji = source.find('🦊').unwrap();
    assert_eq!(
        index.position(emoji + 4).unwrap().character - index.position(emoji).unwrap().character,
        2
    );
    assert_eq!(
        index
            .reparse(
                index.revision(),
                &TextEdit::new(emoji + 1, emoji + 2, String::new())
            )
            .unwrap_err(),
        EditError::InvalidSpan {
            start: emoji + 1,
            end: emoji + 2
        }
    );
    let limited = DocumentIndex::from_parse(
        index.uri(),
        fret_syntax::parse_with_limits(
            source,
            fret_syntax::ParseLimits::default()
                .with(|options| options.max_bytes = source.len() as u32),
        ),
    );
    assert_eq!(
        limited
            .reparse(limited.revision(), &TextEdit::new(0, 0, "x".into()))
            .unwrap_err(),
        EditError::ByteLimitExceeded
    );
    for (old, new) in [
        ("🦊", "😺🐾"),
        ("opacity: 1", "opacity: "),
        ("opacity: )", "opacity: 0.5)"),
        ("library.fret\" as lib", "other.fret\" as other"),
        ("export component", "component"),
    ] {
        let start = index.source().find(old).unwrap();
        let expected = index.source().replacen(old, new, 1);
        index = index
            .reparse(
                index.revision(),
                &TextEdit::new(start, start + old.len(), new.into()),
            )
            .unwrap();
        let fresh = DocumentIndex::new(index.uri(), &expected);
        assert_eq!(index.source(), expected);
        assert_eq!(index.revision(), fresh.revision());
        assert_eq!(index.parse().diagnostics(), fresh.parse().diagnostics());
        assert_eq!(index.imports(), fresh.imports());
        assert_eq!(index.symbols(), fresh.symbols());
        assert_eq!(index.references(), fresh.references());
        assert_eq!(index.constructs(), fresh.constructs());
    }
}

#[test]
fn checks_directive_owners_and_rejects_semantically_invalid_typo_fixes() {
    let catalog = scrubber();
    let mut tag = catalog.get("timeline", "Scrubber").unwrap().clone();
    tag.directives
        .push(fret_data::schema::DirectiveDescriptor::new(
            "visual_from".into(),
            "Bool".into(),
            ["skin".into()].into_iter().collect(),
            Default::default(),
            Default::default(),
        ));
    tag.properties[1] = tag.properties[1].clone().with_key("default_visible".into());
    tag.ports[0] = tag.ports[0]
        .clone()
        .with_default(Some("default_visible".into()));
    let mut catalog = fret_data::schema::DescriptorCatalog::default();
    catalog.register(tag).unwrap();
    let scope = TagScope::default().with_package("timeline".into());
    let index = DocumentIndex::new(
        "demo.fret",
        "@fret(1)\ncomponent Demo() {\n  state shown: Bool = true\n  Scrubber &control(visible: true, visibl: false, defaul_visible <=> shown) @visual_from(&control, .hover)\n}\n",
    );
    assert!(index.parse().is_ok(), "{:?}", index.parse().diagnostics());
    let diagnostics = source_diagnostics(&index, &catalog, &scope);
    assert_eq!(
        diagnostics
            .iter()
            .filter(|item| item.code() == SourceDiagnosticCode::InvalidDirectiveOwner)
            .count(),
        1
    );
    let typos: Vec<_> = diagnostics
        .iter()
        .filter(|item| item.code() == SourceDiagnosticCode::UnknownProperty)
        .collect();
    assert_eq!(typos.len(), 2);
    assert!(typos.iter().all(|item| item.fixes().is_empty()));
}

#[test]
fn slot_rename_recompiles_and_preserves_nested_lexical_aliases() {
    let source = r#"@fret(1)
component Field() { col { slot editor(label: "Label") } }
export component Main() {
    col {
        Field() { fill editor(label: item) {
            col {
                text(item)
                Field() { fill editor(label: item) { text(item) } }
            }
        } }
    }
}
"#;
    let index = DocumentIndex::new("main.fret", source);
    for (word, name, count) in [
        ("editor(label: ", "body", 3),
        ("label: \"", "caption", 3),
        ("item)", "outer", 2),
    ] {
        let plans = plan_rename(
            &[projection(&index)],
            index.uri(),
            index.revision(),
            at(&index, word),
            name,
        )
        .unwrap();
        assert_eq!(plans[0].edits().len(), count);
        let next = Source::new(index.uri(), source)
            .apply(index.revision(), plans[0].edits())
            .unwrap();
        assert!(fret_syntax::parse(next.text()).is_ok());
        fret_data::parse_blueprint(next.text())
            .unwrap()
            .compile(&[])
            .unwrap();
    }
}

#[test]
fn exported_slot_rename_relinks_the_edited_sources_and_rejects_damaged_importers() {
    use fret_data::asset::{
        AssetBytes, AssetUri, LoadOutcome, MemoryAssetProvider, load_blueprint,
    };
    let leaf = DocumentIndex::new(
        "leaf.fret",
        r#"@fret(1)
export component Field() { col { slot editor(label: "Label") } }
"#,
    );
    let main = DocumentIndex::new(
        "main.fret",
        r#"@fret(1)
import { Field } from "./leaf.fret"
export component Main() { Field() { fill editor(label: local) { text(local) } } }
"#,
    );
    let imports = BTreeMap::from([("./leaf.fret".to_owned(), leaf.uri().to_owned())]);
    let docs = [projection(&leaf), Projection::new(&main, imports.clone())];
    let position = at(&leaf, "editor");
    assert!(matches!(
        plan_rename(&docs, leaf.uri(), "old", position, "body"),
        Err(RenameError::Stale(_))
    ));
    let plan = plan_rename(&docs, leaf.uri(), leaf.revision(), position, "body").unwrap();
    assert_eq!(plan.len(), 2);
    let mut provider = MemoryAssetProvider::default();
    for changed in plan {
        let original = if changed.document() == leaf.uri() {
            &leaf
        } else {
            &main
        };
        let next = Source::new(original.uri(), original.source())
            .apply(changed.revision(), changed.edits())
            .unwrap();
        assert_eq!(next.text(), original.source().replace("editor", "body"));
        assert!(fret_syntax::parse(next.text()).is_ok());
        provider
            .insert(
                original.uri(),
                AssetBytes::Shared(next.text().as_bytes().into()),
            )
            .unwrap();
    }
    let LoadOutcome::Ready(blueprint) =
        load_blueprint(&mut provider, &AssetUri::new(main.uri()).unwrap()).unwrap()
    else {
        panic!("missing module")
    };
    blueprint.compile(&[]).unwrap();
    let damaged = DocumentIndex::new(main.uri(), main.source().trim_end_matches(['}', ' ', '\n']));
    let docs = [projection(&leaf), Projection::new(&damaged, imports)];
    assert!(matches!(
        plan_rename(&docs, leaf.uri(), leaf.revision(), position, "body"),
        Err(RenameError::Damaged(_))
    ));
}

#[test]
fn unnamed_slot_payload_is_independent_of_named_slots_and_positional_binders() {
    let source = r#"@fret(1)
component Card() {
    col {
        slot(label: "Default")
        slot footer(label: "Footer")
    }
}
export component Main() {
    col {
        Card() {
            fill(label: a) { text(a) }
            fill footer(label: b) { text(b) }
        }
        Card() {
            fill(label) { text(label) }
            fill footer(other) { text(other) }
        }
    }
}
"#;
    let index = DocumentIndex::new("main.fret", source);
    let rename = |name| {
        plan_rename(
            &[projection(&index)],
            index.uri(),
            index.revision(),
            at(&index, "label: a"),
            name,
        )
    };
    for key in ["anchor", "handle", "part", "wire"] {
        assert!(matches!(rename(key), Err(RenameError::InvalidName(_))));
    }
    let edits = rename("caption").unwrap();
    let next = Source::new(index.uri(), source)
        .apply(index.revision(), edits[0].edits())
        .unwrap();
    assert_eq!(
        next.text(),
        source
            .replace("slot(label:", "slot(caption:")
            .replace("fill(label:", "fill(caption:")
    );
    fret_data::parse_blueprint(next.text())
        .unwrap()
        .compile(&[])
        .unwrap();
}

#[test]
fn branch_outlets_and_shadowed_fill_binders_recompile_atomically() {
    let source = r#"@fret(1)
component Field(flag: Bool = true) {
    col {
        if flag { slot editor(label: "First") } else { slot editor(label: "Second") }
    }
}
export component Main() {
    Field() { fill editor(label: outer) {
        col {
            text(outer)
            Field() { fill editor(label: inner) { text(inner) } }
        }
    } }
}
"#;
    let index = DocumentIndex::new("main.fret", source);
    for (word, name, count) in [
        ("editor(label: \"Second", "body", 4),
        ("label: \"Second", "caption", 4),
        ("outer)", "inner", 2),
    ] {
        let plan = plan_rename(
            &[projection(&index)],
            index.uri(),
            index.revision(),
            at(&index, word),
            name,
        )
        .unwrap();
        assert_eq!(plan[0].edits().len(), count);
        let next = Source::new(index.uri(), source)
            .apply(index.revision(), plan[0].edits())
            .unwrap();
        fret_data::parse_blueprint(next.text())
            .unwrap()
            .compile(&[])
            .unwrap();
    }
    for damaged in [
        source.replace("label: \"Second", "other: \"Second"),
        source.replace("text(inner)", "text(outer)"),
    ] {
        let index = DocumentIndex::new("main.fret", &damaged);
        let (word, name) = if damaged.contains("other:") {
            ("editor(", "body")
        } else {
            ("outer)", "inner")
        };
        assert!(
            plan_rename(
                &[projection(&index)],
                index.uri(),
                index.revision(),
                at(&index, word),
                name
            )
            .is_err()
        );
    }
}

#[test]
fn component_rename_checks_unused_module_bindings() {
    for definition in [
        "struct Thing { n: Int }",
        "enum Thing { A, B }",
        "tokens Thing { n: Int = 1 }",
        "component Thing() { row() }",
    ] {
        let index = DocumentIndex::new(
            "leaf.fret",
            &format!("@fret(1)\n{definition}\nexport component Card() {{ row() }}"),
        );
        assert!(index.parse().is_ok(), "{definition}");
        assert!(matches!(
            plan_rename(
                &[projection(&index)],
                index.uri(),
                index.revision(),
                at(&index, "Card"),
                "Thing"
            ),
            Err(RenameError::Conflict)
        ));
    }
    let leaf = DocumentIndex::new("leaf.fret", "@fret(1)\nexport component Card() { row() }");
    for import in ["import { Card } from", "export { Card } from"] {
        let main = DocumentIndex::new(
            "main.fret",
            &format!("@fret(1)\n{import} \"./leaf.fret\"\ncomponent Widget() {{ row() }}"),
        );
        assert!(main.parse().is_ok());
        let docs = [
            projection(&leaf),
            Projection::new(
                &main,
                BTreeMap::from([("./leaf.fret".into(), leaf.uri().into())]),
            ),
        ];
        assert!(matches!(
            plan_rename(
                &docs,
                leaf.uri(),
                leaf.revision(),
                at(&leaf, "Card"),
                "Widget"
            ),
            Err(RenameError::Conflict)
        ));
    }
}

#[test]
fn slot_payload_preserves_the_exhaustive_reference_api() {
    use fret_tooling::semantic::ReferenceKind as R;
    let doc = DocumentIndex::new(
        "main.fret",
        r#"@fret(1)
component Field() { col { slot editor(label: "Label") } }
component Main() { Field() { fill editor(label: item) { text(item) } } }
"#,
    );
    let payload = doc.references().iter().find(|r| r.name == "label").unwrap();
    match payload.kind {
        R::Param => {}
        R::ImportAlias
        | R::ImportItem
        | R::Node
        | R::Value
        | R::Constant
        | R::Write
        | R::Call
        | R::Action
        | R::Handle
        | R::TokenRoot
        | R::Token
        | R::Type
        | R::TypeQualifier
        | R::Context
        | R::EnumCase
        | R::Skin
        | R::Theme
        | R::Keyframes
        | R::Event
        | R::Output
        | R::Slot
        | R::PublicPart
        | R::PartExport => panic!("unexpected payload kind"),
    }
}

#[test]
fn handle_pseudo_state_outputs_accept_all_canonical_states_and_reject_unknown() {
    let catalog = standard_descriptor_catalog();
    let scope = TagScope::default();
    let valid_source = r#"@fret(1)
export component Demo() {
    row &host() {
        frame {
            when &host.checked || &host.focus_visible || &host.pressed || &host.dragging || &host.focus_within {
                opacity: 1
            }
        }
    }
}
"#;
    let valid_index = DocumentIndex::new("valid.fret", valid_source);
    let valid_diags = source_diagnostics(&valid_index, &catalog, &scope);
    assert!(
        valid_diags.is_empty(),
        "expected no diagnostics for canonical handle pseudo-states, got {valid_diags:?}"
    );

    for &(state, _) in &fret_data::schema::VISUAL_PROJECTION_STATES {
        let src = format!(
            "@fret(1)\nexport component Demo() {{\n    row &host() {{\n        frame {{\n            when &host.{state} {{ opacity: 1 }}\n        }}\n    }}\n}}\n"
        );
        let index = DocumentIndex::new("state.fret", &src);
        let diags = source_diagnostics(&index, &catalog, &scope);
        assert!(
            diags.is_empty(),
            "expected no diagnostics for &host.{state}, got {diags:?}"
        );
    }

    let invalid_source = r#"@fret(1)
export component Demo() {
    row &host() {
        frame {
            when &host.does_not_exist { opacity: 1 }
        }
    }
}
"#;
    let invalid_index = DocumentIndex::new("invalid.fret", invalid_source);
    let invalid_diags = source_diagnostics(&invalid_index, &catalog, &scope);
    assert!(
        invalid_diags
            .iter()
            .any(|d| d.code() == SourceDiagnosticCode::UnknownOutput),
        "expected descriptor.unknown-output for &host.does_not_exist, got {invalid_diags:?}"
    );
}

#[test]
fn slot_rename_cannot_start_on_reserved_wire_key() {
    let source = "@fret(1)\ncomponent View() wraps headless::ScrollArea { col { slot viewport(wire: headless::ScrollArea::Viewport) { col } } }";
    let index = DocumentIndex::new("main.fret", source);
    assert!(index.parse().is_ok());
    assert!(
        plan_rename(
            &[projection(&index)],
            index.uri(),
            index.revision(),
            at(&index, "wire:"),
            "caption"
        )
        .is_err()
    );
}

#[test]
fn guarded_fill_resolves_outer_condition_and_inner_payload_independently() {
    let source = r#"@fret(1)
component Leaf() { slot item(value: true) }
component Demo() {
    state enabled: Bool = true
    Leaf() { fill item(value: enabled) when enabled { text(f"{enabled}") } }
}"#;
    let index = DocumentIndex::new("slots.fret", source);
    assert!(index.parse().is_ok());
    for (usage, declaration, expected) in [
        (
            "enabled { text",
            "enabled: Bool",
            source
                .replace("state enabled", "state renamed")
                .replace("when enabled", "when renamed"),
        ),
        (
            "enabled}",
            "enabled) when",
            source
                .replace("value: enabled", "value: renamed")
                .replace("{enabled}", "{renamed}"),
        ),
    ] {
        let reference = index
            .references()
            .iter()
            .find(|reference| reference.span.start == at(&index, usage))
            .unwrap();
        let (site, _) = index
            .resolve_reference(reference, |_, _| None)
            .unwrap()
            .unwrap();
        assert_eq!(site.symbol().span().start, at(&index, declaration));
        let plans = plan_rename(
            &[projection(&index)],
            index.uri(),
            index.revision(),
            at(&index, usage),
            "renamed",
        )
        .unwrap();
        let changed = Source::new(index.uri(), source)
            .apply(index.revision(), plans[0].edits())
            .unwrap();
        assert_eq!(changed.text(), expected);
    }
}
