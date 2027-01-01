mod support;

use fret_syntax::{
    DiagnosticCode, GreenCursor, GreenElementRef, Parse, SyntaxKind as K, TextEdit, TextRange,
    ast::{self, AstNode, Expr, InoutKind},
    parse, parse_body_item, parse_directive_payload, parse_type, prepare_streaming_prefix,
    reparse_incremental,
};
use support::assert_lossless;

const MODULE: &str = r#"@fret(1)
// Progressive card 🦀
export component Card(inout? active: Bool, inout count: Int = state(1), ...root: Props<Control>)
wraps headless::Tabs::Panel {
    row &card(...root<Layout - pad, Paint, Motion>) @state_scope(panel) @item_group
        @wire(headless::Tabs::Panel) @theme(apply: light, patch: { $Ui.bg: #abc, ink { dim: $ui.text.dim } }) {
        export slot
        export slot { title, caption = label }
        export on { press, change = updated }
        match (tone, active) {
            (.Soft, true) => { radius_start: .concentric },
            _ => { radius_end: .parent_radius },
        }
        when &card.hover && !.disabled { bg: .inherit }
        else when scope::panel.selected { bg: .transparent }
        else { opacity: 0.5 }
        text("你好", ...root<Typography, A11y>)
    }
}
"#;

fn valid(source: &str) -> Parse {
    let p = parse(source);
    assert_lossless(&p, source);
    assert_eq!(p.cursor().green().text_len() as usize, source.len());
    assert!(p.is_ok(), "{source}\n{:#?}", p.diagnostics());
    p
}

fn nodes<T: AstNode>(p: &Parse) -> Vec<T> {
    p.root().descendants().filter_map(T::cast).collect()
}

#[test]
fn ownership_is_separate_from_nullability_and_default_expressions() {
    let source = r#"@fret(1)
component Ports(inout required: Bool, inout? relay: Bool?, inout? bad: Bool = true,
    inout local: Int = state(/* init */ inc(2)), inout legacy: Bool? = null,
    inout old: Bool, inout: Bool, ordinary: Bool = state(true),
    inout other: Bool = pkg::state(true), inout pair: Bool = state(1, 2),
    inout named: Bool = state(x: 1), inout? invalid: Int = state(42)) {}
"#;
    let p = parse(source);
    assert_lossless(&p, source);
    assert_eq!(p.diagnostics().len(), 2, "{:?}", p.diagnostics());
    assert!(
        p.diagnostics()
            .iter()
            .all(|diagnostic| diagnostic.code() == DiagnosticCode::DefaultOnRequiredInout)
    );
    let ports = nodes::<ast::Param>(&p);
    use InoutKind::*;
    assert_eq!(
        ports.iter().map(ast::Param::inout_kind).collect::<Vec<_>>(),
        [
            Some(Controlled),
            Some(Relay),
            Some(Relay),
            Some(LocalState),
            Some(RawDefault),
            Some(Controlled),
            None,
            None,
            Some(RawDefault),
            Some(RawDefault),
            Some(RawDefault),
            Some(Relay),
        ]
    );
    assert!(ports[1].is_optional_inout() && ports[1].type_expr().unwrap().is_nullable());
    assert!(!ports[4].is_optional_inout());
    assert_eq!(ports[2].default_value().unwrap().syntax().text(), "true");
    assert_eq!(
        ports[3].state_initializer().unwrap().syntax().text(),
        "inc(2)"
    );
    assert_eq!(
        ports
            .iter()
            .filter_map(ast::Param::state_initializer)
            .count(),
        1
    );
    assert_eq!(
        ports[11].default_value().unwrap().syntax().text(),
        "state(42)"
    );
}

#[test]
fn forwarding_preserves_order_default_and_alias_direction() {
    let p = valid(
        "@fret(1)\ncomponent A() { B { export slot; export slot { a, b = c, }
        export on press; export on press = submit; export on { press, change = updated }
        export part { panel, caption = label }; fill => slot } }",
    );
    let body = &nodes::<ast::NodeBody>(&p)[0];
    let slots: Vec<_> = body.exported_slots().collect();
    assert_eq!(slots.len(), 3);
    assert!(slots[0].is_default() && slots[0].inner_slot().is_none());
    assert!(!slots[1].is_default());
    assert_eq!(slots[1].inner_slot().unwrap().syntax().text(), "a");
    assert_eq!(slots[2].name().unwrap().syntax().text(), "b");
    assert_eq!(slots[2].inner_slot().unwrap().syntax().text(), "c");
    assert_eq!(nodes::<ast::ExportSlotGroup>(&p)[0].slots().count(), 2);
    assert_eq!(
        body.exported_events()
            .map(|event| event.inner_event().unwrap().syntax().text().to_owned())
            .collect::<Vec<_>>(),
        ["press", "submit", "press", "updated"]
    );
    assert_eq!(body.exported_parts().count(), 2);
    assert_eq!(nodes::<ast::SlotDelegation>(&p).len(), 1);
}

#[test]
fn root_filters_keep_exclusions_local_and_leave_comparisons_alone() {
    for alias in ["Control", "Surface"] {
        let ty = parse_type(&format!("Props<{alias}>"));
        assert!(ty.is_ok());
        let args = nodes::<ast::TypeExpr>(&ty)[0].arguments().unwrap();
        assert_eq!(args.types().next().unwrap().syntax().text(), alias);
    }
    let p = valid(
        "@fret(1)\ncomponent A(...root: Props<Surface>) {
        row(...root, ...root<Layout - pad - gap, /* split */ Paint,\nMotion,>, visible: a < b) {
            text(label, ...root<Typography, A11y>)
        }
    }",
    );
    let caps = nodes::<ast::Param>(&p)[0].root_capabilities().unwrap();
    assert_eq!(
        caps.capabilities().next().unwrap().syntax().text(),
        "Surface"
    );
    let spreads = nodes::<ast::RootSpread>(&p);
    assert!(spreads[0].capabilities().is_none());
    let filter = spreads[1].capabilities().unwrap();
    assert_eq!(
        filter
            .capabilities()
            .map(|n| n.syntax().text().to_owned())
            .collect::<Vec<_>>(),
        ["Layout", "Paint", "Motion"]
    );
    let slices: Vec<_> = filter.slices().collect();
    assert_eq!(
        slices[0]
            .exclusions()
            .map(|k| k.syntax().text().to_owned())
            .collect::<Vec<_>>(),
        ["pad", "gap"]
    );
    assert_eq!(slices[1].exclusions().count(), 0);
    assert_eq!(spreads[2].capabilities().unwrap().slices().count(), 2);
    assert_eq!(
        nodes::<ast::BinaryExpr>(&p)[0].operator().unwrap().kind(),
        K::Lt
    );
}

#[test]
fn skin_rules_share_patterns_and_ladders_across_all_owners() {
    let rules = "match (tone, size) {
        (.Strong, .Small) | (.Soft, _) => { radius_top: .concentric },
        _ => { when .first_item { radius_bottom: .parent_radius } else { bg: .inherit } },
    }
    when .first_item { color: .transparent }
    /* join */ else when .last_item { match tone { _ => { color: .inherit } } }
    else when .focused { opacity: 1 } else { opacity: 0 }";
    let p = valid(&format!(
        "@fret(1)\nskin A {{ {rules} part label {{ {rules} }} }}
        @mod override A {{ part label {{ {rules} }} }}
        component Demo() {{ row {{ {rules} when .hover {{ {rules} }} }} }}"
    ));
    assert_eq!(nodes::<ast::SkinBody>(&p)[0].matches().count(), 1);
    assert_eq!(nodes::<ast::SkinLeafBody>(&p)[0].matches().count(), 1);
    assert_eq!(nodes::<ast::ModPartBody>(&p)[0].matches().count(), 1);
    assert_eq!(nodes::<ast::NodeBody>(&p)[0].skin_matches().count(), 1);
    assert_eq!(nodes::<ast::SkinMatch>(&p).len(), 10);
    let skin = &nodes::<ast::SkinBody>(&p)[0];
    let m = skin.matches().next().unwrap();
    assert!(matches!(m.scrutinee(), Some(Expr::Tuple(_))));
    let arms: Vec<_> = m.arms().collect();
    let pat = arms[0].pattern().unwrap();
    assert_eq!(pat.cases().count(), 2);
    let tuple = pat.cases().next().unwrap().tuple().unwrap();
    assert_eq!(
        tuple
            .elements()
            .next()
            .unwrap()
            .cases()
            .next()
            .unwrap()
            .dot_case()
            .unwrap()
            .member()
            .unwrap()
            .text(),
        "Strong"
    );
    assert_eq!(
        arms[1]
            .pattern()
            .unwrap()
            .cases()
            .next()
            .unwrap()
            .binder()
            .unwrap()
            .identifier()
            .unwrap()
            .text(),
        "_"
    );
    assert_eq!(arms[1].body().unwrap().whens().count(), 1);
    let when = skin.whens().next().unwrap();
    assert_eq!(when.items().count(), 1);
    let branches: Vec<_> = when.branches().collect();
    assert_eq!(branches.len(), 3);
    assert_eq!(
        branches[0].condition().unwrap().syntax().text(),
        ".last_item"
    );
    assert_eq!(branches[0].matches().count(), 1);
    assert!(branches[2].condition().is_none());
    assert_eq!(branches[2].items().count(), 1);
    let values: Vec<_> = nodes::<ast::DotEnum>(&p)
        .iter()
        .map(|d| d.member().unwrap().text().to_owned())
        .collect();
    for keyword in [
        "first_item",
        "last_item",
        "concentric",
        "parent_radius",
        "inherit",
        "transparent",
    ] {
        assert!(values.iter().any(|v| v == keyword));
    }
}

#[test]
fn contextual_words_and_structural_match_keep_their_original_kinds() {
    let p = valid("@fret(1)\nskin A { match: 1; when .hover {}\nelse: 2; state_scope: 3 }
        component View() { state_scope() { match x { _ => { let a = 1; match a { _ => { row } } } } } }");
    assert_eq!(nodes::<ast::Property>(&p).len(), 3);
    assert_eq!(nodes::<ast::MatchNode>(&p).len(), 2);
    assert!(nodes::<ast::SkinMatch>(&p).is_empty());
    assert!(nodes::<ast::StateScope>(&p).is_empty());
    let p = valid(
        "@fret(1)\ncomponent C() { row {
        match x { .A => {} _ => { let a = 1; match a { _ => { bg: .inherit } } } }
        when .hover { bg: .transparent }
        match x { .B => {} _ => { slot } }
    } }",
    );
    assert_eq!(nodes::<ast::MatchNode>(&p).len(), 1);
    assert_eq!(nodes::<ast::SkinMatch>(&p).len(), 2);
}

#[test]
fn state_scope_declarations_and_predicate_reads_preserve_receiver_identity() {
    let p = valid(
        "@fret(1)\ncomponent Panel() {
        row &row @state_scope(local) {
            @state_scope(group);
            when &row.selected || .focused { bg: .inherit }
            when scope::Card.hover && !.disabled { opacity: 1 }
            when &scope.pressed { opacity: 0 }
            when model.hover || other::Card.hover || &row?.hover { opacity: 1 }
            on press => emit activate()
            export slot
            Child()
        }
    }",
    );
    let scopes = nodes::<ast::StateScope>(&p);
    assert_eq!(scopes.len(), 2);
    assert!(scopes.iter().all(|scope| scope.body().is_none()));
    assert_eq!(
        nodes::<ast::Node>(&p)[0]
            .state_scopes()
            .next()
            .unwrap()
            .name()
            .unwrap()
            .syntax()
            .text(),
        "local"
    );
    let body = nodes::<ast::Node>(&p)[0].body().unwrap();
    let declarations: Vec<_> = body.state_scopes().collect();
    assert_eq!(declarations.len(), 1);
    assert_eq!(declarations[0].name().unwrap().syntax().text(), "group");
    assert_eq!(body.whens().count(), 4);
    assert_eq!(nodes::<ast::On>(&p).len(), 1);
    assert_eq!(body.exported_slots().count(), 1);
    assert_eq!(
        nodes::<ast::Node>(&p)[1].name().unwrap().syntax().text(),
        "Child"
    );
    let fields = nodes::<ast::PostfixField>(&p);
    assert_eq!(
        fields[0].state_handle().unwrap().name().unwrap().text(),
        "row"
    );
    assert_eq!(fields[0].member().unwrap().text(), "selected");
    assert_eq!(fields[1].state_scope().unwrap().text(), "Card");
    assert_eq!(
        fields[2].state_handle().unwrap().name().unwrap().text(),
        "scope"
    );
    assert!(
        fields[3..]
            .iter()
            .all(|f| f.state_handle().is_none() && f.state_scope().is_none())
    );
}

#[test]
fn node_directives_and_header_share_the_nominal_role_path() {
    let p = valid(MODULE);
    let controller = nodes::<ast::WrapsClause>(&p)[0].controller().unwrap();
    let directives = nodes::<ast::Node>(&p)[0].directives().collect::<Vec<_>>();
    assert!(directives[0].is_item_group());
    let wire = directives[1].wire_path().unwrap();
    assert_eq!(wire.segments().count(), 3);
    assert_eq!(wire.syntax().text(), controller.syntax().text());
    assert_eq!(directives[2].theme_patch().unwrap().entries().count(), 2);
    valid("@fret(1)\ncomponent A() { row(@item_group, @wire(headless::Tabs::Panel)) }");
    for bad in [
        "@item_group(true)",
        "@wire()",
        "@wire(foo::bar::Baz)",
        "@wire(headless::Tabs)",
        "@wire(headless::Tabs::Panel, extra)",
        r#"@wire(headless::"Tabs"::Panel)"#,
        r#"@wire(headless::Tabs::"Panel")"#,
        "@wire(42)",
    ] {
        let p = parse_directive_payload(bad);
        assert_lossless(&p, bad);
        assert!(!p.is_ok(), "{bad}");
    }
}

#[test]
fn patch_entries_keep_dollars_paths_groups_and_static_rhs() {
    let p = valid(
        r#"@fret(1)
component Panel() { row @theme(patch: {
    $pkg::Palette.surface.bg: $ui.text.high,
    space.sm: 2dp + 4dp,
    nested { radius { small: 8dp } },
    $Ui.scale["2xl"]: 16dp,
}) }"#,
    );
    let patch = nodes::<ast::DirectiveAttachment>(&p)[0]
        .theme_patch()
        .unwrap();
    let entries: Vec<_> = patch.entries().collect();
    assert!(entries[0].has_dollar());
    assert_eq!(entries[0].path().unwrap().head().count(), 2);
    assert_eq!(entries[0].path().unwrap().segments().count(), 2);
    assert!(matches!(entries[0].value(), Some(Expr::Token(_))));
    assert!(!entries[1].has_dollar());
    let path = entries[1].path().unwrap();
    assert_eq!(path.head().next().unwrap().text(), "space");
    assert_eq!(path.segments().count(), 1);
    assert!(matches!(entries[1].value(), Some(Expr::Binary(_))));
    let group = entries[2]
        .group()
        .unwrap()
        .entries()
        .next()
        .unwrap()
        .group()
        .unwrap();
    assert_eq!(
        group
            .entries()
            .next()
            .unwrap()
            .value()
            .unwrap()
            .syntax()
            .text(),
        "8dp"
    );
    assert_eq!(entries[3].path().unwrap().segments().count(), 2);
    for bad in [
        "@theme()",
        "@theme(patch: ref)",
        "@theme(patch: {}, patch: {})",
        "@theme(patch: { $Ui.bg: })",
    ] {
        let p = parse_directive_payload(bad);
        assert_lossless(&p, bad);
        assert!(!p.is_ok(), "{bad}");
    }
}

#[test]
fn malformed_rules_recover_before_the_next_component() {
    for bad in [
        "row(...root<>)",
        "row(...root<Layout - >)",
        "row { export slot named = }",
        "row { export slot {} }",
        "row { match x { .A => { bg: } } }",
        "row { when .hover {} else when .focused {",
        "row { when .hover {} else when",
        "row { match x { _ => { row } .A => { bg: .inherit } } }",
    ] {
        let source = format!("@fret(1)\ncomponent Bad() {{ {bad}\n}}\ncomponent Next() {{ row }}");
        let p = parse(&source);
        assert_lossless(&p, &source);
        assert!(!p.is_ok(), "{source}");
        assert_eq!(
            p.root().children().filter_map(ast::Component::cast).count(),
            2,
            "{source} {:?}",
            p.diagnostics()
        );
    }
    for export in [
        "slot *",
        "slot { * }",
        "slot { field = * }",
        "on *",
        "on { press, * }",
    ] {
        let source = format!("Child {{ export {export}\nexport on next }}");
        let p = parse_body_item(&source);
        assert_lossless(&p, &source);
        assert!(
            p.diagnostics()
                .iter()
                .any(|d| d.message().contains("wildcard"))
        );
        assert!(
            nodes::<ast::ExportOn>(&p)
                .iter()
                .any(|item| item.name().is_some_and(|key| key.syntax().text() == "next"))
        );
    }
}

#[test]
fn prefix_completion_and_incremental_updates_match_strict_parsing() {
    let mut previous = parse("@fret(1)\n");
    for end in MODULE.char_indices().map(|(i, _)| i).chain([MODULE.len()]) {
        let prepared = prepare_streaming_prefix(&MODULE[..end]);
        assert!(prepared.stats.parse_attempts <= 3);
        assert!(prepared.source.starts_with(&MODULE[..prepared.safe_len]));
        let strict = parse(&prepared.source);
        assert!(strict.is_ok(), "{prepared:?}");
        let offset = previous
            .source()
            .chars()
            .zip(prepared.source.chars())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum::<usize>();
        let edited = reparse_incremental(
            &previous,
            TextEdit::new(
                TextRange::new(offset as u32, previous.source().len() as u32),
                prepared.source[offset..].into(),
            ),
        );
        assert_eq!(edited.cursor().green(), strict.cursor().green());
        assert!(edited.is_ok());
        previous = edited;
    }
    assert_eq!(previous.source(), MODULE);
    for (key, replacement) in [
        ("inout?", "inout"),
        ("Layout - pad", "Surface"),
        (".Soft", ".Solid"),
        (".inherit", ".transparent"),
        ("$Ui.bg", "surface.base"),
        ("panel.selected", "panel.focused"),
    ] {
        let start = MODULE.find(key).unwrap() as u32;
        let edited = reparse_incremental(
            &previous,
            TextEdit::new(
                TextRange::new(start, start + key.len() as u32),
                replacement.into(),
            ),
        );
        let strict = valid(&MODULE.replacen(key, replacement, 1));
        assert_eq!(edited.cursor().green(), strict.cursor().green());
        assert!(edited.is_ok());
        assert_eq!(edited.reparse_stats().full_fallbacks, 0, "{key}");
    }
}

#[test]
fn partial_rules_keep_the_last_complete_sibling() {
    let prefix = "@fret(1)\ncomponent C() { row { when .hover { opacity: 1 } ";
    for tail in [
        "else when .",
        "match x { .A => { bg: .inherit }, .B =>",
        "export slot { title, caption =",
        "export on press =",
        "@theme(patch: { $Ui.bg: #fff, ink:",
        "@state_scope(group)\nrow(...root<Layout -",
    ] {
        let prepared = prepare_streaming_prefix(&format!("{prefix}{tail}"));
        assert!(
            prepared.source.contains("opacity: 1"),
            "{tail}: {prepared:?}"
        );
        valid(&prepared.source);
    }
}

// Only borrowed cursor operations are in the measured walk. Each leaf must
// alias the original UTF-8 snapshot, including zero-width recovery tokens.
fn walk(node: GreenCursor<'_>, source: &str) -> usize {
    node.children_with_tokens()
        .map(|child| match child {
            GreenElementRef::Node(n) => walk(n, source),
            GreenElementRef::Token(t) => {
                assert_eq!(
                    t.text().as_ptr(),
                    source[t.range().start as usize..].as_ptr()
                );
                t.text().len()
            }
        })
        .sum()
}

#[test]
fn borrowed_cursor_walk_visits_every_byte_without_copying() {
    for source in [
        MODULE,
        &MODULE.replace("...root<Typography, A11y>", "...root<>"),
    ] {
        let p = parse(source);
        assert_eq!(walk(p.cursor(), p.source()), source.len());
    }
}

#[test]
fn incomplete_filters_and_directives_keep_completed_arguments() {
    let prefix = "@fret(1)\ncomponent C() { row(pad: 2dp, ";
    for tail in [
        "...root<",
        "...root<Layout",
        "...root<Layout, Paint",
        "...root<Layout -",
        "@wire(headless::",
    ] {
        let prepared = prepare_streaming_prefix(&format!("{prefix}{tail}"));
        assert!(prepared.source.starts_with(prefix), "{tail}: {prepared:?}");
        valid(&prepared.source);
    }
    for bad in ["@wire(42)", "@wire(other::Tabs)", "@theme(patch: invalid)"] {
        let p = parse_body_item(&format!("row {bad} {{ export on next }}"));
        assert_eq!(p.diagnostics().len(), 1, "{bad}: {:?}", p.diagnostics());
        assert_eq!(nodes::<ast::ExportOn>(&p).len(), 1);
    }
}

#[test]
fn rule_ladders_are_flat_and_nested_patches_respect_depth_limits() {
    let source = format!(
        "@fret(1)\nskin A {{ when .hover {{}} {} else {{}} }}",
        "else when .pressed {} ".repeat(256)
    );
    let parsed = valid(&source);
    assert_eq!(nodes::<ast::WhenBlock>(&parsed)[0].branches().count(), 257);
    let source = format!(
        "@fret(1)\ncomponent A() {{ row @theme(patch: {{ {} fg: #123 {} }}) }}",
        "group { ".repeat(80),
        " }".repeat(80)
    );
    let parsed = parse(&source);
    assert_lossless(&parsed, &source);
    assert!(
        parsed
            .diagnostics()
            .iter()
            .any(|d| d.code() == fret_syntax::DiagnosticCode::DepthLimitExceeded)
    );
}

#[test]
fn theme_patch_colons_parse_records_with_or_without_spread() {
    let p = valid(
        r#"@fret(1)
component A() { row @theme(patch: {
    $Ui.text.body: { ...$Ui.text.body, size: 16rem },
    $Ui.text.body: { size: 16rem, weight: 600 },
}) }"#,
    );
    let entries = nodes::<ast::ThemePatchEntry>(&p);
    assert_eq!(entries.len(), 2);
    for (entry, (fields, spreads)) in entries.iter().zip([(1, 1), (2, 0)]) {
        assert!(entry.group().is_none());
        let Some(Expr::Record(record)) = entry.value() else {
            panic!("expected a record in {}", entry.syntax().text());
        };
        assert_eq!(record.fields().count(), fields);
        assert_eq!(record.spreads().count(), spreads);
    }
    let spread = &nodes::<ast::RecordSpread>(&p)[0];
    assert!(matches!(spread.value(), Some(Expr::Token(_))));
}

#[test]
fn theme_patch_accepts_reserved_and_string_keys_with_path_suffixes() {
    let p = valid(
        r#"@fret(1)
component A() { row @theme(patch: {
    surface { fill: #123456 }, on: #fff, in: #000, "2xl": 16rem, "50": 50%,
    "labels"["50"].on["2xl"]: #abc, pkg::Ui.in: #fff,
}) }"#,
    );
    let patch = &nodes::<ast::ThemePatch>(&p)[0];
    let entries: Vec<_> = patch.entries().collect();
    assert_eq!(entries.len(), 7);
    let group = entries[0].group().unwrap();
    assert!(entries[0].value().is_none());
    let fill = group.entries().next().unwrap();
    assert_eq!(fill.path().unwrap().head().next().unwrap().text(), "fill");
    assert_eq!(fill.value().unwrap().syntax().text(), "#123456");
    for (entry, expected) in
        entries[1..6]
            .iter()
            .zip(["on", "in", r#""2xl""#, r#""50""#, r#""labels""#])
    {
        let path = entry.path().unwrap();
        let head: Vec<_> = path.head().collect();
        assert_eq!(head.len(), 1);
        assert_eq!(head[0].text(), expected);
        assert!(entry.value().is_some());
    }
    let path = entries[5].path().unwrap();
    let segments: Vec<_> = path.segments().collect();
    assert!(matches!(segments.as_slice(), [
        ast::TokenSegment::StringIndex(first), ast::TokenSegment::Field(field), ast::TokenSegment::StringIndex(last),
    ] if first.text() == r#""50""# && field.syntax().text() == "on" && last.text() == r#""2xl""#));
    assert_eq!(entries[6].path().unwrap().head().count(), 2);
}

#[test]
fn state_scope_header_continuations_do_not_capture_contextual_tags() {
    let p = valid(
        r#"@fret(1)
component A() {
    row &card
      @item_group
      @state_scope(panel) { when .hover { opacity: 1 } }
    row &other
      @item_group
      @state_scope(popup)
    { when .hover { opacity: 0 } }
    row
    state_scope() { Child() }
}"#,
    );
    let nodes = nodes::<ast::Node>(&p);
    assert_eq!(nodes.len(), 5);
    for (node, name) in nodes.iter().zip(["panel", "popup"]) {
        let scope = node.state_scopes().next().unwrap();
        assert_eq!(scope.name().unwrap().syntax().text(), name);
        assert!(node.directives().next().unwrap().is_item_group());
        assert_eq!(node.body().unwrap().whens().count(), 1);
    }
    assert!(nodes[2].state_scopes().next().is_none());
    assert_eq!(nodes[3].name().unwrap().syntax().text(), "state_scope");
}

#[test]
fn state_scope_is_not_a_standalone_wrapper_or_component_declaration() {
    for body in [
        "state_scope panel { row }",
        "state_scope panel",
        "row { state_scope panel { Child() } }",
        "row { Child() {}; state_scope panel }",
    ] {
        let source = format!("@fret(1)\ncomponent A() {{ {body} }}");
        let p = parse(&source);
        assert_lossless(&p, &source);
        assert!(!p.is_ok(), "{body}");
        assert!(
            nodes::<ast::StateScope>(&p)
                .iter()
                .all(|scope| scope.body().is_none())
        );
    }
}

#[test]
fn nested_undecided_matches_are_rewritten_inside_skin_matches() {
    let prefix = "@fret(1)\ncomponent A() { row { match value { _ => {\n        match empty { _ => {} }\n        match middle { _ => { match inner { _ => { let number = 1 } } } }\n";
    for ending in [
        "when .hover { opacity: 1 } }",
        "} _ => { opacity: 1 }",
        "},",
    ] {
        let p = valid(&format!("{prefix}{ending} }} }} }}"));
        assert_eq!(nodes::<ast::SkinMatch>(&p).len(), 4);
        assert!(nodes::<ast::MatchNode>(&p).is_empty());
        let body = &nodes::<ast::NodeBody>(&p)[0];
        let outer = body.skin_matches().next().unwrap();
        let arm = outer.arms().next().unwrap().body().unwrap();
        let matches: Vec<_> = arm.skin_matches().collect();
        assert_eq!(matches.len(), 2);
        let nested = matches[1].arms().next().unwrap().body().unwrap();
        assert_eq!(nested.skin_matches().count(), 1);
    }
    let p = valid(&format!("{prefix} }} }} }} }}"));
    assert_eq!(nodes::<ast::MatchNode>(&p).len(), 4);
    assert!(nodes::<ast::SkinMatch>(&p).is_empty());
}

#[test]
fn standalone_export_slot_keeps_its_deprecation_suffix() {
    for separator in [" ", "\n"] {
        let source = format!(
            "@fret(1)\ncomponent A() {{ row {{ export slot{separator}@deprecated(note: \"old\")\nexport on press }} }}"
        );
        let p = valid(&source);
        let body = &nodes::<ast::NodeBody>(&p)[0];
        let slot = body.exported_slots().next().unwrap();
        assert!(slot.is_default());
        assert!(slot.inner_slot().is_none());
        let suffixes: Vec<_> = slot.deprecations().collect();
        assert_eq!(suffixes.len(), 1);
        assert_eq!(suffixes[0].syntax().text(), "@deprecated(note: \"old\")");
        assert_eq!(body.exported_events().count(), 1);
    }
    let named = valid(
        "@fret(1)\ncomponent A() { Child() { export slot error\nexport slot title = heading @deprecated(note: \"old\") } }",
    );
    let body = &nodes::<ast::NodeBody>(&named)[0];
    let slots: Vec<_> = body.exported_slots().collect();
    assert_eq!(slots.len(), 2);
    assert!(!slots[0].is_default());
    assert_eq!(slots[0].name().unwrap().syntax().text(), "error");
    assert_eq!(slots[0].inner_slot().unwrap().syntax().text(), "error");
    assert!(!slots[1].is_default());
    assert_eq!(slots[1].name().unwrap().syntax().text(), "title");
    assert_eq!(slots[1].inner_slot().unwrap().syntax().text(), "heading");
    assert_eq!(slots[1].deprecations().count(), 1);
}

#[test]
fn wire_path_requires_exactly_one_positional_argument() {
    for bad in [
        "row @wire(path: headless::Tabs::Panel)",
        "row @wire(headless::Tabs::Panel, extra)",
    ] {
        let p = parse_body_item(bad);
        assert_lossless(&p, bad);
        assert!(
            p.diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.code() == DiagnosticCode::InvalidDirectiveArguments)
        );
        let directives = nodes::<ast::DirectiveAttachment>(&p);
        assert_eq!(directives.len(), 1);
        assert!(directives[0].wire_path().is_none());
    }
}

#[test]
fn else_when_requires_same_line_but_else_block_allows_newline() {
    let source = "row { when .hover {} else\nwhen .pressed {} }";
    let p = parse_body_item(source);
    assert_lossless(&p, source);
    assert_eq!(p.diagnostics().len(), 1, "{:?}", p.diagnostics());
    assert!(p.diagnostics()[0].message().contains("LBrace"));
    assert_eq!(nodes::<ast::WhenBlock>(&p).len(), 2);
    let branch = &nodes::<ast::WhenElse>(&p)[0];
    assert!(branch.condition().is_none());

    let p = valid("@fret(1)\ncomponent A() { row { when .hover {} else\n{ opacity: 0 } } }");
    let branch = &nodes::<ast::WhenElse>(&p)[0];
    assert!(branch.condition().is_none());
    assert_eq!(branch.items().count(), 1);
}

#[test]
fn wildcard_aliases_keep_following_exports_and_do_not_fallback_to_outer_names() {
    let source = r#"row {
    export slot { title = *, * = caption, ok }
    export on { press = *, * = change, ok }
    export part { label = *, * = panel: Skin<Paint> @deprecated(note: "old"), ok }
}"#;
    let p = parse_body_item(source);
    assert_lossless(&p, source);
    assert_eq!(p.diagnostics().len(), 6, "{:?}", p.diagnostics());
    assert!(
        p.diagnostics()
            .iter()
            .all(|diagnostic| diagnostic.message().contains("wildcard"))
    );

    let body = &nodes::<ast::NodeBody>(&p)[0];
    let slots: Vec<_> = body.exported_slots().collect();
    let events: Vec<_> = body.exported_events().collect();
    let parts: Vec<_> = body.exported_parts().collect();
    assert_eq!((slots.len(), events.len(), parts.len()), (3, 3, 3));
    assert!(slots[0].inner_slot().is_none());
    assert!(events[0].inner_event().is_none());
    assert!(parts[0].inner_part().is_none());
    assert_eq!(slots[2].inner_slot().unwrap().syntax().text(), "ok");
    assert_eq!(events[2].inner_event().unwrap().syntax().text(), "ok");
    assert_eq!(parts[2].inner_part().unwrap().syntax().text(), "ok");
    assert!(parts[1].capabilities().is_some());
    assert_eq!(parts[1].deprecations().count(), 1);
}

#[test]
fn misplaced_positional_directives_are_not_first_properties() {
    for directive in ["@wire(headless::Tabs::Panel)", "@item_group"] {
        let source = format!("text({directive}, \"hello\")");
        let p = parse_body_item(&source);
        assert_lossless(&p, &source);
        assert_eq!(p.diagnostics().len(), 1, "{source}: {:?}", p.diagnostics());
        assert_eq!(
            p.diagnostics()[0].code(),
            DiagnosticCode::InvalidPositionalProperty
        );
    }
}

#[test]
fn nominal_wire_and_guarded_fill_syntax() {
    let p = valid(
        "@fret(1)\ncomponent Panel() { row @wire(foo::Bar::Baz) { fill a(x) when enabled => slot b(x: x) { row }; fill c when enabled { row } } }",
    );
    let fills = nodes::<ast::FillSlot>(&p);
    assert_eq!(fills.len(), 2);
    assert!(fills.iter().all(|f| f.guard().is_some()));
    let old = parse("@fret(1)\ncomponent Panel() { row { fill body(relay: true) { slot } } }");
    assert!(!old.is_ok());
    assert!(format!("{:?}", old.diagnostics()).contains("=> slot"));
}

#[test]
fn spread_first_node_matches() {
    for arms in [
        "true=>{...Base},false=>{opacity:0.5}",
        "true=>{opacity:0.5},false=>{...Base}",
        "true=>{...Base},false=>{...Base}",
        "true=>{match flag {_=>{...Base}}},false=>{...Base}",
    ] {
        let src = format!(
            "@fret(1)\n skin Base {{opacity:0.2}} export component App(flag:Bool) {{row {{ match flag {{{arms}}} }} }}"
        );
        let p = valid(&src);
        assert!(!nodes::<ast::SkinMatch>(&p).is_empty());
        assert!(nodes::<ast::MatchNode>(&p).is_empty());
    }
}
