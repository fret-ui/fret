#[allow(dead_code)]
mod support;
use fret_compiler::{
    CompileOptions, CompileOutput, MemoryPackageFs, compile_package, query::QueryDb,
    sema::ConstValue,
};
use fret_loader::{
    BundleRole, DAG_DESCRIPTOR_LEN, DAG_HEADER_LEN, OP_BRANCH_FALSE, OP_FIELD_OR_TUPLE_GET,
    OP_PHI_MERGE, OP_VARIANT_PAYLOAD_GET, SafeBytes, SectionKind, verify_flat_expr_dag_directory,
};

fn package(source: &str) -> MemoryPackageFs {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "app/fret.toml",
        "[package]\nname='app'\nversion='1.0.0'\nrole='app'\nentry='src/main.fret'\n",
    );
    fs.insert_text("app/src/main.fret", source);
    fs
}
fn compile(source: &str) -> CompileOutput {
    compile_package(&package(source), "app", None, &CompileOptions::default())
}
struct NegativeCase {
    name: &'static str,
    body: &'static str,
    code: &'static str,
}
struct PositiveCase {
    name: &'static str,
    body: &'static str,
}
struct FoldCase {
    name: &'static str,
    body: &'static str,
    expected: ConstValue,
}

#[test]
fn sibling_uniqueness() {
    let cases = [
        NegativeCase {
            name: "skin_call_named",
            body: "skin Base(x: Bool) { opacity: 1.0 }\ncomponent Child() { row(skin: Base(x: true, x: false)) }",
            code: "E207",
        },
        NegativeCase {
            name: "token_leaf",
            body: "tokens T { x: Int = 1; x: Int = 2 }",
            code: "E413",
        },
        NegativeCase {
            name: "token_quoted",
            body: "tokens T { sm: Int = 1; \"sm\": Int = 2 }",
            code: "E413",
        },
        NegativeCase {
            name: "token_group",
            body: "tokens T { g { x: Int = 1 } g { y: Int = 2 } }",
            code: "E413",
        },
        NegativeCase {
            name: "token_collision",
            body: "tokens T { g: Int = 1; g { y: Int = 2 } }",
            code: "E413",
        },
        NegativeCase {
            name: "token_group_then_leaf",
            body: "tokens T { g { x: Int = 1 } g: Int = 2 }",
            code: "E413",
        },
        NegativeCase {
            name: "token_nested_empty",
            body: "tokens T { g { \"\": Int = 1 } }",
            code: "E413",
        },
        NegativeCase {
            name: "token_group_empty",
            body: "tokens T { \"\" { x: Int = 1 } }",
            code: "E413",
        },
        NegativeCase {
            name: "token_empty",
            body: "tokens T { \"\": Int = 1 }",
            code: "E413",
        },
        NegativeCase {
            name: "theme_leaf",
            body: "tokens T { x: Int = 1 }\ntheme dark for T { x = 2; \"x\" = 3 }",
            code: "E413",
        },
        NegativeCase {
            name: "theme_group",
            body: "tokens T { g { x: Int = 1; y: Int = 2 } }\ntheme dark for T { g { x = 2 } g { y = 3 } }",
            code: "E413",
        },
        NegativeCase {
            name: "theme_leaf_then_group",
            body: "tokens T { g: Int = 1 }\ntheme dark for T { g = 2; g { x = 3 } }",
            code: "E413",
        },
        NegativeCase {
            name: "theme_nested_empty",
            body: "tokens T { g { x: Int = 1 } }\ntheme dark for T { g { \"\" = 2 } }",
            code: "E413",
        },
        NegativeCase {
            name: "theme_group_empty",
            body: "tokens T { g { x: Int = 1 } }\ntheme dark for T { \"\" { x = 2 } }",
            code: "E413",
        },
        NegativeCase {
            name: "theme_empty",
            body: "tokens T { x: Int = 1 }\ntheme dark for T { \"\" = 1 }",
            code: "E413",
        },
        NegativeCase {
            name: "theme_collision",
            body: "tokens T { g { x: Int = 1 } }\ntheme dark for T { g { x = 2 } g = 3 }",
            code: "E413",
        },
        NegativeCase {
            name: "struct_field",
            body: "struct Pair { x: Int, x: Bool }",
            code: "E207",
        },
        NegativeCase {
            name: "enum_variant",
            body: "enum Mode { One, One }",
            code: "E207",
        },
        NegativeCase {
            name: "enum_payload",
            body: "enum Mode { One(x: Int, x: Bool) }",
            code: "E207",
        },
        NegativeCase {
            name: "struct_generic",
            body: "struct Pair<T, T> { x: T }",
            code: "E207",
        },
        NegativeCase {
            name: "enum_generic",
            body: "enum Mode<T, T> { One(T) }",
            code: "E207",
        },
        NegativeCase {
            name: "type_generic",
            body: "type Pair<T, T> = List<T>",
            code: "E207",
        },
        NegativeCase {
            name: "fn_generic",
            body: "fn identity<T, T>(x: T) -> T = x",
            code: "E207",
        },
        NegativeCase {
            name: "component_generic",
            body: "component Child<T, T>(x: T) { row }",
            code: "E207",
        },
        NegativeCase {
            name: "fn_param",
            body: "fn add(x: Int, x: Int) -> Int = x",
            code: "E207",
        },
        NegativeCase {
            name: "skin_param",
            body: "skin Base(x: Bool, x: Bool) { opacity: 1.0 }",
            code: "E207",
        },
        NegativeCase {
            name: "component_param",
            body: "component Child(x: Int, x: Int) { row }",
            code: "E207",
        },
        NegativeCase {
            name: "component_root",
            body: "component Child(...root: Props<Paint>, ...root: Props<Paint>) { row(...root) }",
            code: "E207",
        },
        NegativeCase {
            name: "action_payload",
            body: "action save(x: Int, x: Int)",
            code: "E207",
        },
        NegativeCase {
            name: "event_payload",
            body: "component Child() { event save(x: Int, x: Int); row }",
            code: "E207",
        },
        NegativeCase {
            name: "call_named",
            body: "fn add(x: Int) -> Int = x\nconst v: Int = add(x: 1, x: 2)",
            code: "E207",
        },
        NegativeCase {
            name: "call_collision",
            body: "fn add(x: Int) -> Int = x\nconst v: Int = add(1, x: 2)",
            code: "E207",
        },
        NegativeCase {
            name: "slot_field",
            body: "component Child() { slot detail(x: 1, x: 2) }",
            code: "E410",
        },
        NegativeCase {
            name: "slot_config",
            body: "component Child() { slot detail(anchor: true, anchor: true) }",
            code: "E410",
        },
        NegativeCase {
            name: "record",
            body: "struct Pair { x: Int }\nconst v: Pair = { x: 1, x: 2 }",
            code: "E207",
        },
        NegativeCase {
            name: "keyframe",
            body: "keyframes fade { from { opacity: 0.0; opacity: 0.5 } to { opacity: 1.0 } }",
            code: "E_DUPLICATE_PROP",
        },
        NegativeCase {
            name: "unknown",
            body: "fn add(x: Int) -> Int = x\nconst v: Int = add(y: 2)",
            code: "E205",
        },
        NegativeCase {
            name: "excess",
            body: "fn add(x: Int) -> Int = x\nconst v: Int = add(1, 2)",
            code: "E205",
        },
        NegativeCase {
            name: "missing",
            body: "fn add(x: Int) -> Int = x\nconst v: Int = add()",
            code: "E205",
        },
    ];
    let mut failures = Vec::new();
    for case in cases {
        let source = format!(
            "@fret(1)\n{}\nexport component App() {{ row }}\n",
            case.body
        );
        let out = compile(&source);
        if out.fretb.is_some()
            || !out.diagnostics.iter().any(|d| {
                d.code == case.code
                    && (case.name.ends_with("empty")
                        || case.code == "E205"
                        || !d.related_spans.is_empty())
            })
        {
            failures.push(format!("{} {:?}", case.name, out.diagnostics));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn duplicate_and_invalid_rhs_are_independent() {
    for (prefix, key, sep, end, good, code) in [
        ("tokens T { ", "g { x: Int = ", " } ", " } }", "1", "E413"),
        (
            "tokens T { g { x: Int = 0 } }\ntheme dark for T { ",
            "g { x = ",
            " } ",
            " } }",
            "1",
            "E413",
        ),
        ("tokens T { ", "x: Int = ", "; ", " }", "1", "E413"),
        (
            "tokens T { x: Int = 0 }\ntheme dark for T { ",
            "x = ",
            "; ",
            " }",
            "1",
            "E413",
        ),
        ("fn pick(", "x: Int = ", ", ", ") -> Int = x", "1", "E207"),
        (
            "fn pick(x: Int) -> Int = x\nconst v: Int = pick(",
            "x: ",
            ", ",
            ")",
            "1",
            "E207",
        ),
        ("struct R { ", "x: Int = ", ", ", " }", "1", "E207"),
        (
            "component Child(",
            "x: Int = ",
            ", ",
            ") { row }",
            "1",
            "E207",
        ),
        (
            "skin Base(",
            "x: Bool = ",
            ", ",
            ") { opacity: 1.0 }",
            "true",
            "E207",
        ),
        (
            "struct R { x: Int }\nconst v: R = { ",
            "x: ",
            ", ",
            " }",
            "1",
            "E207",
        ),
        (
            "keyframes fade { from { ",
            "opacity: ",
            "; ",
            " } to { opacity: 1.0 } }",
            "0.5",
            "E_DUPLICATE_PROP",
        ),
    ] {
        let bad = "\"wrong\"";
        for (a, b) in [(good, bad), (bad, good), (bad, bad)] {
            let start = format!("@fret(1)\n{prefix}");
            let source =
                format!("{start}{key}{a}{sep}{key}{b}{end}\nexport component App() {{ row }}\n");
            let out = compile(&source);
            assert!(out.fretb.is_none(), "{source}");
            let first = start.len() as u32;
            let second = first + (key.len() + a.len() + sep.len()) as u32;
            assert!(
                out.diagnostics.iter().any(|d| d.code == code
                    && d.span.is_some_and(|s| s.0 == second)
                    && d.related_spans.first().is_some_and(|r| r.span.0 == first)),
                "{source}\n{:?}",
                out.diagnostics
            );
            for (at, _) in source.match_indices(bad) {
                let rhs = (at as u32, (at + bad.len()) as u32);
                assert!(
                    out.diagnostics
                        .iter()
                        .any(|d| d.span == Some(rhs) && matches!(d.code.as_str(), "E413" | "E205")),
                    "{source}\n{rhs:?} {:?}",
                    out.diagnostics
                );
            }
        }
    }
}

#[test]
fn legal_overrides_and_scopes() {
    let cases = [
        PositiveCase {
            name: "theme_extends",
            body: "tokens T { x: Color = #fff }\ntheme dark for T { x = #000 }\ntheme dim for T extends dark { x = #333 }\nexport component App() { row(bg: $T.x) @theme(apply: dim) }",
        },
        PositiveCase {
            name: "theme_apply",
            body: "tokens T { x: Color = #fff }\ntheme dark for T { x = #000 }\ntheme dim for T { x = #333 }\nexport component App() { row(bg: $T.x) @theme(apply: [dark, dim]) }",
        },
        PositiveCase {
            name: "segments",
            body: "tokens T { \"a.b\": Int = 3; a { b: Int = 8 } }\nconst result: Int = $T[\"a.b\"] + $T.a.b\nexport component App() { text(f\"{result}\") }",
        },
        PositiveCase {
            name: "ratio",
            body: "tokens T { portion: Ratio = 50% }\ntheme half for T { portion = 25% }\nexport component App() { row(opacity: $T.portion) }",
        },
        PositiveCase {
            name: "record_spread",
            body: "struct R { x: Int }\nfn update(base: R) -> R = { ...base, x: 2 }\nexport component App() { row }",
        },
        PositiveCase {
            name: "record_segments",
            body: "struct R { x: Int }\nfn update(base: R) -> R = { x: 1, ...base, x: 2, ...base, x: 3 }\nexport component App() { row }",
        },
        PositiveCase {
            name: "skin_spread",
            body: "skin Base { bg: #000 }\nskin Derived { ...Base; bg: #fff }\nexport component App() { row(skin: Derived) }",
        },
        PositiveCase {
            name: "forwarding",
            body: "export component App(...root: Props<Paint>) { row(bg: #000, ...root, bg: #fff) }",
        },
        PositiveCase {
            name: "refinement",
            body: "export component App() { row(scale: 1.0, scale_x: 2.0) }",
        },
        PositiveCase {
            name: "tiers",
            body: "skin Base { bg: #fff; when .hover { bg: #eee } when .disabled { bg: #aaa } }\nexport component App() { row(skin: Base) }",
        },
        PositiveCase {
            name: "parts",
            body: "skin Base { part face { bg: #000 } part label { bg: #fff } }\nexport component App() { row }",
        },
        PositiveCase {
            name: "exclusive_slots",
            body: "component Child(flag: Bool) { row { if flag { slot item } else { slot item } } }\nexport component App() { Child(flag: true) { fill item { row } } }",
        },
        PositiveCase {
            name: "wildcards",
            body: "fn pick(pair: (Int, Int)) -> Int = match pair { (_, _) => 1 }\nexport component App() { row }",
        },
        PositiveCase {
            name: "list_barrier",
            body: "struct Node { children: List<Node> }\nexport component App(node: Node) { row }",
        },
        PositiveCase {
            name: "bounded",
            body: "export component App() @max_depth(3, remaining as rem) { col { if rem > 0 { App() } } }",
        },
    ];
    let mut failures = Vec::new();
    for case in cases {
        let source = format!("@fret(1)\n{}\n", case.body);
        let out = compile(&source);
        if out.fretb.is_none() {
            failures.push(format!("{} {:?}", case.name, out.diagnostics));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn folded_values() {
    let cases = [
        FoldCase {
            name: "quoted_segment_and_group_have_distinct_values",
            body: "tokens T { \"a.b\": Int = 3; a { b: Int = 8 } }\nconst result: Int = $T[\"a.b\"] + $T.a.b",
            expected: ConstValue::Int(11),
        },
        FoldCase {
            name: "fold_named_argument_reorder",
            body: "fn sub(a: Int, b: Int) -> Int = a - b\nconst result: Int = sub(b: 2, a: 9)",
            expected: ConstValue::Int(7),
        },
        FoldCase {
            name: "fold_named_default_argument",
            body: "fn sub(a: Int = 9, b: Int = 4) -> Int = a - b\nconst result: Int = sub(b: 2)",
            expected: ConstValue::Int(7),
        },
        FoldCase {
            name: "fold_format_precision",
            body: r#"const result: String = f"{1.25:.3}""#,
            expected: ConstValue::String("1.250".into()),
        },
        FoldCase {
            name: "fold_enum_payload",
            body: "enum Choice { A(Int), B(Int) }\nconst result: Int = match Choice::B(42) { .A(x) => 0, .B(x) => x }",
            expected: ConstValue::Int(42),
        },
        FoldCase {
            name: "fold_tuple_projection",
            body: "const result: Int = (8, 12).1",
            expected: ConstValue::Int(12),
        },
        FoldCase {
            name: "or_pattern_third_alternative",
            body: "enum Choice { A(Int), B(Int), C(Int) }\nconst result: Int = match Choice::C(31) { .A(x) | .B(x) | .C(x) => x }",
            expected: ConstValue::Int(31),
        },
        FoldCase {
            name: "nested_or_pattern",
            body: "enum Inner { X(Int), Y(Int) }\nenum Choice { Left(Inner), Right(Int) }\nconst result: Int = match Choice::Left(Inner::Y(37)) { .Left(.X(x) | .Y(x)) | .Right(x) => x }",
            expected: ConstValue::Int(37),
        },
        FoldCase {
            name: "swapped_tuple_binders",
            body: "enum Choice { Pair((Int, Int)) }\nconst result: Int = match Choice::Pair((13, 5)) { .Pair((a, b)) | .Pair((b, a)) => a - b }",
            expected: ConstValue::Int(8),
        },
        FoldCase {
            name: "or_pattern_first_alternative",
            body: "enum Choice { A(Int), B(Int) }\nconst result: Int = match Choice::A(17) { .A(x) | .B(x) => x }",
            expected: ConstValue::Int(17),
        },
        FoldCase {
            name: "or_pattern_second_alternative",
            body: "enum Choice { A(Int), B(Int) }\nconst result: Int = match Choice::B(29) { .A(x) | .B(x) => x }",
            expected: ConstValue::Int(29),
        },
    ];
    for case in cases {
        let source = format!(
            "@fret(1)\n{}\nexport component App() {{ text(f\"{{result}}\") }}\n",
            case.body
        );
        let fs = package(&source);
        let mut db = QueryDb::new(512);
        let project = db.load_package_graph(&fs, "app", None).unwrap();
        let table = db
            .module_item_table(project.files_by_path["app/src/main.fret"])
            .unwrap();
        let result = table.consts.values().find(|c| c.name == "result").unwrap();
        assert_eq!(
            result.value.as_ref(),
            Some(&case.expected),
            "{} {:?}",
            case.name,
            table.diagnostics
        );
        let out = support::compile(&fs, "app", None);
        support::Bundle::verify(out.fretb.as_deref().unwrap(), BundleRole::App, None);
    }
}

#[test]
fn or_pattern_bindings() {
    for (name, ty, other, code, expected) in [
        ("or_pattern_type_mismatch", "String", "x", "E205", "types"),
        (
            "or_pattern_binding_set_mismatch",
            "Int",
            "y",
            "E101",
            "names",
        ),
    ] {
        let source = format!(
            "@fret(1)\nenum Choice {{ A(Int), B({ty}) }}\nexport component App(v: Choice) {{ text(f\"{{match v {{ .A(x) | .B({other}) => x }}}}\") }}\n"
        );
        let out = compile(&source);
        assert!(out.fretb.is_none(), "{name}");
        assert!(
            out.diagnostics.iter().any(|d| d.code == code
                && d.message.contains("or-pattern")
                && d.message.contains(expected)),
            "{name} {:?}",
            out.diagnostics
        );
    }
}

fn projection_dag(source: &str) -> Vec<[u8; 8]> {
    let out = compile(source);
    assert!(out.fretb.is_some(), "{source}\n{:?}", out.diagnostics);
    let bundle = support::Bundle::verify(out.fretb.as_deref().unwrap(), BundleRole::App, None);
    let dags = bundle.require_section(SectionKind::FlatExprDag);
    let (count, start) = verify_flat_expr_dag_directory(dags, BundleRole::App).unwrap();
    let (ops, remainder) = dags[start..].as_chunks::<8>();
    assert!(remainder.is_empty());
    // Registers and branch offsets are local to one DAG, including parameter defaults.
    let mut projections = (0..count).filter_map(|i| {
        let desc = SafeBytes(&dags[DAG_HEADER_LEN + i * DAG_DESCRIPTOR_LEN..]);
        let offset = desc.u32_le(0).unwrap() as usize;
        let len = usize::from(desc.u16_le(4).unwrap());
        let dag = &ops[offset..offset + len];
        dag.iter()
            .any(|op| op[0] == OP_VARIANT_PAYLOAD_GET)
            .then_some(dag)
    });
    let dag = projections
        .next()
        .unwrap_or_else(|| panic!("{source}\n{ops:?}"));
    assert!(projections.next().is_none(), "{source}");
    dag.to_vec()
}

fn operand(op: &[u8; 8], i: usize) -> usize {
    usize::from(u16::from_le_bytes([op[i], op[i + 1]]))
}

fn guarded_merges(ops: &[[u8; 8]]) -> Vec<(usize, usize, usize)> {
    let mut merges = Vec::new();
    for (index, op) in ops
        .iter()
        .enumerate()
        .filter(|(_, op)| op[0] == OP_PHI_MERGE)
    {
        let (yes, no, marker) = (operand(op, 2), operand(op, 4), operand(op, 6));
        let guard = &ops[marker];
        assert_eq!(guard[0], OP_BRANCH_FALSE);
        let split = marker + 1 + operand(guard, 4);
        assert_eq!(split + operand(guard, 6), index);
        assert!(
            (marker + 1..split).contains(&yes) && (split..index).contains(&no),
            "{ops:?}"
        );
        merges.push((index, yes, no));
    }
    merges
}

#[test]
fn emitted_alternatives_guard_payload_reads() {
    for component in [
        r#"App(v: Choice) { text(f"{match v { .A(x) | .B(x) => x }}") }"#,
        "App(v: Choice = Choice::A(17), out: Int = match v { .A(x) | .B(x) => x }) { row }",
        r#"App(v: Choice) { match v { .A(x) | .B(x) => { text(f"{x}") } } }"#,
        r#"App(v: Choice) { button { on click => { match v { .A(x) | .B(x) => emit save(x) } } } }"#,
    ] {
        let source = format!(
            "@fret(1)\nenum Choice {{ A(Int), B(Int) }}\naction save(x: Int)\nexport component {component}\n"
        );
        let ops = projection_dag(&source);
        let reads: Vec<_> = ops
            .iter()
            .enumerate()
            .filter(|(_, op)| op[0] == OP_VARIANT_PAYLOAD_GET)
            .map(|(i, op)| (i, operand(op, 4)))
            .collect();
        let [(left, 0), (right, 1)] = reads[..] else {
            panic!("{source}\n{ops:?}")
        };
        assert!(
            guarded_merges(&ops)
                .iter()
                .any(|&(_, yes, no)| (yes, no) == (left, right)),
            "{source}\n{ops:?}"
        );
    }
}

#[test]
fn multiple_and_nested_alternatives_preserve_selection() {
    for (decl, pattern) in [
        (
            "enum Choice { A(Int), B(Int), C(Int) }",
            ".A(x) | .B(x) | .C(x)",
        ),
        (
            "enum Inner { X(Int), Y(Int) }\nenum Choice { Left(Inner), Right(Int) }",
            ".Left(.X(x) | .Y(x)) | .Right(x)",
        ),
    ] {
        let ops = projection_dag(&format!(
            "@fret(1)\n{decl}\nexport component App(v: Choice, out: Int = match v {{ {pattern} => x }}) {{ row }}\n"
        ));
        let merges = guarded_merges(&ops);
        let payload = |i: usize| ops[i][0] == OP_VARIANT_PAYLOAD_GET;
        assert!(
            merges.iter().any(|&(inner, a, b)| payload(a)
                && payload(b)
                && merges.iter().any(|&(_, yes, c)| yes == inner && payload(c))),
            "{ops:?}"
        );
    }
}

#[test]
fn swapped_binders_merge_by_name() {
    // A positional enum payload has a single type. Destructure its pair as a tuple.
    let source = "@fret(1)\nexport enum Choice { Pair((Int, Int)) }\nexport component App(v: Choice, out: Int = match v { .Pair((a, b)) | .Pair((b, a)) => a - b }) { row }\n";
    let ops = projection_dag(source);
    let first = source.replace("a - b", "a");
    assert_eq!(
        default_digest(&first),
        default_digest(&first.replace(".Pair((a, b)) |", ".Pair((a, b)) => a,"))
    );
    let fields = guarded_merges(&ops)
        .into_iter()
        .filter(|&(_, a, b)| {
            ops[a][0] == OP_FIELD_OR_TUPLE_GET && ops[b][0] == OP_FIELD_OR_TUPLE_GET
        })
        .map(|(_, a, b)| (operand(&ops[a], 4), operand(&ops[b], 4)))
        .collect::<Vec<_>>();
    assert_eq!(fields, [(0, 1), (1, 0)], "{ops:?}");
}

#[test]
fn duplicate_annotations_are_resolved_independently() {
    for body in [
        "tokens T { x: Missing = 1; x: Missing = 2 }",
        "struct R { x: Missing, x: Missing }",
        "enum E { A(x: Missing, x: Missing) }",
        "enum E { A(Missing), A(Missing) }",
        "action save(x: Missing, x: Missing)",
        "component Child() { event save(x: Missing, x: Missing); row }",
        "component Child(x: Missing, x: Missing) { row }",
        "fn pick(x: Missing, x: Missing) -> Int = 0",
        "skin Base(x: Missing, x: Missing) { opacity: 1.0 }",
    ] {
        let source = format!("@fret(1)\n{body}\nexport component App() {{ row }}\n");
        let out = compile(&source);
        assert!(
            out.diagnostics
                .iter()
                .any(|d| matches!(d.code.as_str(), "E207" | "E413") && !d.related_spans.is_empty()),
            "{source} {:?}",
            out.diagnostics
        );
        for (i, name) in source.match_indices("Missing") {
            assert!(
                out.diagnostics.iter().any(
                    |d| d.code == "E201" && d.span == Some((i as u32, (i + name.len()) as u32))
                ),
                "{source} {:?}",
                out.diagnostics
            );
        }
    }
}

fn rejected(source: &str, code: &str) -> CompileOutput {
    let out = compile(source);
    assert!(
        out.fretb.is_none() && out.diagnostics.iter().any(|d| d.code == code),
        "{source}\n{:?}",
        out.diagnostics
    );
    out
}

#[test]
fn positional_after_named_is_not_a_duplicate() {
    for body in [
        "fn f(a: Int = 1, b: Int = 2, c: Int = 3) -> Int = a + b + c\nconst result: Int = f(c: 9, 5)\nexport component App() { row }",
        "fn sub(a: Int, b: Int) -> Int = a - b\nconst result: Int = sub(b: 2, 9)\nexport component App() { row }",
        "action sub(a: Int, b: Int)\nexport component App() { button { on click => emit sub(b: 2, 9) } }",
        "export component App() { event sub(a: Int, b: Int); button { on click => emit self::sub(b: 2, 9) } }",
        r#"action sub(a: Int, b: Int)
keymap { @shortcut("F2", sub(b: 2, 9)) }
export component App() { row }"#,
    ] {
        for (body, bad_rhs) in [
            (body.to_owned(), false),
            (
                body.replace(", 9)", r#", f"{1:.2}")"#)
                    .replace(", 5)", r#", f"{1:.2}")"#),
                true,
            ),
        ] {
            let source = format!("@fret(1)\n{body}\n");
            let out = rejected(&source, "E205");
            assert!(
                out.diagnostics
                    .iter()
                    .any(|d| d.code == "E205" && d.message.contains("positional argument after"))
                    && !out.diagnostics.iter().any(|d| d.code == "E207"),
                "{source}\n{:?}",
                out.diagnostics
            );
            if bad_rhs {
                assert!(
                    out.diagnostics.iter().any(|d| d.code == "E210"),
                    "{source}\n{:?}",
                    out.diagnostics
                );
            }
        }
    }
}

#[test]
fn skin_spread_arguments() {
    let spread = "@fret(1)\nskin Base(x: Bool) { opacity: 1.0 }\nskin Derived(v: Bool) { ...Base(x: v) }\nexport component App() { row(skin: Derived(v: true)) }\n";
    verified(spread);
    let secret = spread
        .replace(
            "skin Derived(v: Bool)",
            "type Flag = Secret<Bool>\nskin Derived(v: Flag)",
        )
        .replace("row(skin: Derived(v: true))", "row");
    let out = rejected(&secret, "E501");
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.code == "E501" && d.message.contains("skin selector")),
        "{:?}",
        out.diagnostics
    );
    for (args, code, message) in [
        ("x: true, x: false", "E207", "duplicate"),
        ("", "E416", "missing"),
        ("y: true", "E416", "unknown"),
        (r#"x: "wrong""#, "E416", "invalid"),
    ] {
        let source = format!(
            "@fret(1)\nskin Base(x: Bool) {{ opacity: 1.0 }}\nskin Derived {{ ...Base({args}) }}\nexport component App() {{ row(skin: Derived) }}\n"
        );
        let out = rejected(&source, code);
        assert!(
            out.diagnostics.iter().any(|d| d.code == code
                && d.message.contains(message)
                && !d.related_spans.is_empty()),
            "{:?}",
            out.diagnostics
        );
    }
}

#[test]
fn skin_types_are_resolved_in_the_declaration() {
    let source = "@fret(1)\nenum Size { Sm, Lg }\nskin Box(size: Size) { opacity: 1.0 }\ncomponent Panel<Size>(v: Size) { row(skin: Box(size: .Sm)) }\nexport component App() { Panel(v: 42) }\n";
    verified(source);
    rejected(&source.replace("size: .Sm", "size: 42"), "E416");
}

#[test]
fn reordered_skin_arguments_have_formal_layout() {
    for value in [
        "flag ? Base(b: true, a: 1) : Base(b: false, a: 2)",
        "Base(b: true, a: 1)",
    ] {
        verified(&format!(
            "@fret(1)\nskin Base(a: Int, b: Bool) {{ opacity: 1.0 }}\nexport component App(flag: Bool) {{ row(skin: {value}) }}\n"
        ));
    }
}

fn verified(source: &str) -> CompileOutput {
    let out = compile(source);
    assert!(out.fretb.is_some(), "{source}\n{:?}", out.diagnostics);
    support::Bundle::verify(out.fretb.as_deref().unwrap(), BundleRole::App, None);
    out
}

#[test]
fn duplicate_writable_properties() {
    for props in ["value <=> a, value <=> b", "value: a, value <=> b"] {
        let source = format!(
            "@fret(1)\nexport component App(inout a: String, inout b: String) {{ text_input({props}) }}\n"
        );
        let out = rejected(&source, "E_DUPLICATE_PROP");
        assert!(
            out.diagnostics
                .iter()
                .any(|d| d.code == "E_DUPLICATE_PROP" && !d.related_spans.is_empty())
        );
    }
}

#[test]
fn invalid_constants_never_fold() {
    for (body, code) in [
        (r#"const result: String = f"{1:.2}""#, "E210"),
        ("enum E { A(Int) }\nconst result: E = E::A()", "E205"),
        (
            "enum E { A(Int) }\nconst result: Int = match E::A(1) { .A(a, b) => a }",
            "E213",
        ),
    ] {
        let source = format!("@fret(1)\n{body}\nexport component App() {{ row }}\n");
        let mut db = QueryDb::new(512);
        let project = db
            .load_package_graph(&package(&source), "app", None)
            .unwrap();
        let table = db
            .module_item_table(project.files_by_path["app/src/main.fret"])
            .unwrap();
        let result = table.consts.values().find(|c| c.name == "result").unwrap();
        assert!(result.value.is_none(), "{source} {:?}", result.value);
        rejected(&source, code);
    }
}

fn default_digest(source: &str) -> String {
    let mut fs = package(source);
    fs.insert_text(
        "app/fret.toml",
        "[package]\nname='app'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/main.fret'\n",
    );
    let out = compile_package(&fs, "app", None, &CompileOptions::default());
    let interface = out
        .public_interface
        .as_ref()
        .unwrap_or_else(|| panic!("{source}\n{:?}", out.diagnostics));
    let entry = interface.entry(".", "App").unwrap();
    let fingerprint = entry.parameters["out"]
        .default_fingerprint
        .as_deref()
        .unwrap();
    let digest = fingerprint.splitn(3, ':').nth(2).unwrap();
    assert_ne!(digest, "expression-only", "{source}");
    digest.to_owned()
}

// Constant indices alone do not prove parity. Compare the verified operations
// and the typed constant records they reference against a literal initializer.
fn default_dag(source: &str) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let out = verified(source);
    let bundle = support::Bundle::verify(out.fretb.as_deref().unwrap(), BundleRole::App, None);
    let dags = bundle.require_section(SectionKind::FlatExprDag);
    let (count, start) = verify_flat_expr_dag_directory(dags, BundleRole::App).unwrap();
    assert!(count > 0, "{source}");
    let pool = SafeBytes(bundle.require_section(SectionKind::StringAndSymPool));
    let word = |off| pool.u32_le(off).unwrap() as usize;
    let string_start = 32 + 8 * word(0);
    let strings = pool.slice(string_start, word(4)).unwrap();
    let offset = string_start + word(4) + 4 * word(8);
    let constants = pool.slice(offset, 24 * word(12)).unwrap();
    // Unit enum constructors encode their discriminant directly in the DAG.
    // The owner ordinal may change when an initializer references another declaration.
    let mut program = dags.to_vec();
    for desc in program[DAG_HEADER_LEN..start]
        .as_chunks_mut::<DAG_DESCRIPTOR_LEN>()
        .0
    {
        desc[10..12].fill(0);
    }
    (program, constants.to_vec(), strings.to_vec())
}

#[test]
fn constants_public_defaults_and_emitted_dags_agree() {
    use ConstValue::{Bool, Int, Length, List, Record, U64};
    let sub = "fn sub(a: Int = 9, b: Int = 4) -> Int = a - b";
    let pair = "export struct Pair { x: Int, y: Int }";
    for (decl, ty, expr, literal, expected) in [
        ("", "Int", "match 42u64 { 42u64 => 7, _ => 0 }", "7", Int(7)),
        (
            "",
            "Int",
            "match 18446744073709551615u64 { 42u64 => 7, _ => 9 }",
            "9",
            Int(9),
        ),
        (
            "",
            "u64",
            "match 42u64 { 41u64 | 4_2u64 => 8u64, _ => 0u64 }",
            "8u64",
            U64(8),
        ),
        (
            "",
            "Int",
            "match (1, 2, 3) { (a, _, c) => a + c }",
            "4",
            Int(4),
        ),
        ("", "Int", "match (1, 2, 3) { (_, _, c) => c }", "3", Int(3)),
        ("", "Int", "match (1, 2, 3) { (a, _, _) => a }", "1", Int(1)),
        ("", "Int", "match 1 { _ => 5 }", "5", Int(5)),
        // In v1 a second tuple column can guard both alternatives while
        // preserving fallthrough to the next arm when the guard fails.
        (
            "const cond: Bool = true",
            "Int",
            "match (2, cond) { (1 | 2, true) => 8, _ => 3 }",
            "8",
            Int(8),
        ),
        (
            "const cond: Bool = false",
            "Int",
            "match (1, cond) { (1 | 2, true) => 8, _ => 3 }",
            "3",
            Int(3),
        ),
        (sub, "Int", "sub(b: 3, a: 10)", "7", Int(7)),
        (sub, "Int", "sub(b: 2)", "7", Int(7)),
        (sub, "Int", "sub()", "5", Int(5)),
        ("", "Int", "-(4 + 2) * 3 + 20 % 7", "-12", Int(-12)),
        ("", "Number", "9 / 2", "4.5", ConstValue::float(4.5)),
        (
            "",
            "Bool",
            "!(1 > 2) && (3 <= 4 || false)",
            "true",
            Bool(true),
        ),
        ("", "Bool", "1 != 1 || 5 == 4", "false", Bool(false)),
        ("const x: Int? = null", "Int", "x ?? 8", "8", Int(8)),
        ("const x: Int? = 0", "Int", "x ?? 8", "0", Int(0)),
        ("", "Int", "2 < 1 ? 0 : 3 + 4", "7", Int(7)),
        (
            pair,
            "Pair",
            "{ y: 3 * 2, x: 2 + 1 }",
            "{ x: 3, y: 6 }",
            Record([("x".into(), Int(3)), ("y".into(), Int(6))].into()),
        ),
        (
            "",
            "List<Int>",
            "[1 + 2, 4 * 2]",
            "[3, 8]",
            List(vec![Int(3), Int(8)]),
        ),
        ("", "Int", "[3, 8][1]", "8", Int(8)),
        (
            "",
            "Length",
            "2dp + 3dp",
            "5dp",
            Length {
                unit_tag: fret_loader::LEN_TAG_DP,
                value_bits: 5f32.to_bits(),
            },
        ),
        (
            "",
            "Angle",
            "90deg + 90deg",
            "180deg",
            ConstValue::float(std::f64::consts::PI),
        ),
        (
            "",
            "Duration",
            "1s + 250ms",
            "1250ms",
            ConstValue::float(1250.0),
        ),
    ] {
        assert_default(decl, ty, expr, literal, expected);
    }
}

#[track_caller]
fn assert_default(decl: &str, ty: &str, expr: &str, literal: &str, expected: ConstValue) {
    let source = |init: &str| {
        format!("@fret(1)\n{decl}\nexport component App(out: {ty} = {init}) {{ row }}\n")
    };
    let fs = package(&format!(
        "@fret(1)\n{decl}\nconst result: {ty} = {expr}\nexport component App() {{ row }}\n"
    ));
    let mut db = QueryDb::new(512);
    let project = db.load_package_graph(&fs, "app", None).unwrap();
    let table = db
        .module_item_table(project.files_by_path["app/src/main.fret"])
        .unwrap();
    let result = table.consts.values().find(|c| c.name == "result").unwrap();
    assert_eq!(
        result.value.as_ref(),
        Some(&expected),
        "{expr}: {:?}",
        table.diagnostics
    );
    assert_eq!(
        default_digest(&source(expr)),
        default_digest(&source(literal)),
        "{expr}"
    );
    assert_eq!(
        default_dag(&source(expr)),
        default_dag(&source(literal)),
        "{expr}"
    );
}

#[test]
fn nullable_and_null_defaults_agree() {
    use ConstValue::{Bool, Int};
    verified(
        "@fret(1)\nexport component App(flag: Bool?, out: Int = match flag { true => 1, _ => 0 }) { row }",
    );
    for (decl, ty, expr, literal, expected) in [
        (
            "export enum E { A(Int), B }\nconst x: E? = null",
            "Int",
            "match x { .A(v) => v, _ => 0 }",
            "0",
            Int(0),
        ),
        ("", "Bool", "null == 1dp", "false", Bool(false)),
        ("", "Bool", "null != 1.5", "true", Bool(true)),
        (
            "",
            "Int",
            "match null { 1 => 3, null => 1, _ => 2 }",
            "1",
            Int(1),
        ),
        (
            "const flag: Bool? = null",
            "Int",
            "match flag { true => 1, _ => 2 }",
            "2",
            Int(2),
        ),
        (
            "const flag: Bool? = false",
            "Int",
            "match flag { false => 1, _ => 2 }",
            "1",
            Int(1),
        ),
        (
            "",
            "Size?",
            "2dp + 3dp",
            "5dp",
            ConstValue::Length {
                unit_tag: fret_loader::LEN_TAG_DP,
                value_bits: 5f32.to_bits(),
            },
        ),
        (
            "",
            "Color",
            ".transparent",
            "#00000000",
            ConstValue::Color([0; 4]),
        ),
    ] {
        assert_default(decl, ty, expr, literal, expected);
    }
}

#[test]
fn numeric_edge_defaults_agree() {
    for expr in ["-9223372036854775808", "-(9223372036854775808)"] {
        assert_default(
            "",
            "Int",
            expr,
            "-9223372036854775807 - 1",
            ConstValue::Int(i64::MIN),
        );
    }
    for expr in [
        "-0.0 == 0.0",
        "-0.0dp == 0.0dp",
        "-0deg == 0deg",
        "-0ms == 0ms",
    ] {
        assert_default("", "Bool", expr, "true", ConstValue::Bool(true));
    }
}

#[test]
fn payload_and_composite_defaults_agree() {
    use ConstValue::{Bool, Int, List};
    let decl = "export enum E { B, A(Int) }\nconst v: E = .A(1)";
    assert_default(decl, "Int", "match v { .A(x) => x, _ => 2 }", "1", Int(1));
    assert_default(decl, "Bool", "v == .A(2)", "false", Bool(false));
    assert_default(decl, "Bool", "v == .A(1)", "true", Bool(true));
    assert_default(
        "export enum E { B, A(n: Int, flag: Bool) }\nconst v: E = .A(n: 3, flag: true)",
        "Int",
        "match v { .A(n: x, flag: true) => x, _ => 0 }",
        "3",
        Int(3),
    );
    assert_default(
        "export enum E { A, B }\nconst x: E? = null",
        "E",
        "x ?? .A",
        ".A",
        ConstValue::Enum {
            name: "A".into(),
            variant: 0,
            payload: None,
        },
    );
    assert_default(
        "export enum E { A, B }\nconst x: E? = .B",
        "E",
        "x ?? .A",
        ".B",
        ConstValue::Enum {
            name: "B".into(),
            variant: 1,
            payload: None,
        },
    );
    assert_default("", "Int", "[[1 + 2], [4]][0][0]", "3", Int(3));
    assert_default(
        "const xs: List<Int>? = [3]",
        "List<Int>",
        "xs ?? [4]",
        "[3]",
        List(vec![Int(3)]),
    );
    assert_default(
        "const ink: Color? = #00000000",
        "Color",
        "ink ?? #fff",
        "#00000000",
        ConstValue::Color([0; 4]),
    );
    assert_default(
        "",
        "String",
        r#"match true { true => "hello", _ => "other" }"#,
        r#""hello""#,
        ConstValue::String("hello".into()),
    );
}

#[test]
fn size_clamp_uses_the_checked_operand_type_in_public_defaults() {
    let source = "@fret(1)\nexport component App(out: Size = clamp(10dp, .fill, 100dp)) { row }";
    verified(source);
    let other = source.replace(".fill", ".fit");
    assert_ne!(default_digest(source), default_digest(&other));
}

#[test]
fn skin_match_binders_shadow_skin_lets() {
    let source = r#"@fret(1)
skin Badge {
    let x = true
    when (match false { x => x }) { opacity: 0.2 }
    when (match .hover { x => x }) { opacity: 0.3 }
}
export component App() { row(skin: Badge) }"#;
    let mut db = QueryDb::default();
    let project = db
        .load_package_graph(&package(source), "app", None)
        .unwrap();
    let lut = db.theme_skin_lut(project.root).unwrap();
    let table = lut.states.values().next().unwrap();
    assert_eq!(table.row_for(0, 0), Some([].as_slice()));
    assert_eq!(table.row_for(0, 1), Some([(1, false)].as_slice()));
    verified(source);
}

#[test]
fn unknown_guard_inputs_do_not_hide_state_dependencies() {
    for expr in [
        "match (count, .hover) { (_, x) => x }",
        "match (count, .hover) { (1, x) => x, _ => .pressed }",
        // Wildcards consume index and format results at compile time. Their
        // runtime instructions are outside the skin ABI.
        "match [count > 0, .hover][1] { _ => true }",
        "match [count > 0, .hover] { _ => false }",
        "({ a: count, b: .hover }).b",
        "match [count > 0, false][.hover ? 0 : 1] { _ => true }",
        "match count { 1 => .hover, x => x > 2 }",
        "pick(.Pair(n: count, flag: .hover))",
        "match count { 1 => false, _ => .hover }",
        r#"match f"{count}{.hover}" { _ => true }"#,
    ] {
        let source = format!(
            "@fret(1)\nenum Mode {{ Pair(n: Int, flag: Bool) }}\nfn pick(v: Mode) -> Bool = match v {{ .Pair(flag: f, ...) => f }}\nskin Badge(count: Int) {{ when ({expr}) {{ opacity: 0.5 }} }}\nexport component App() {{ row(skin: Badge(count: 1)) }}"
        );
        let mut db = QueryDb::default();
        let project = db
            .load_package_graph(&package(&source), "app", None)
            .unwrap();
        let lut = db.theme_skin_lut(project.root).unwrap();
        let table = lut.states.values().next().unwrap();
        assert_eq!(table.pseudo_mask & 1, 1, "{expr}");
        verified(&source);
    }
}

#[test]
fn skin_probes_share_constant_patterns_and_preserve_unselected_axes() {
    let source = r#"@fret(1)
fn selected(value: u64, enabled: Bool = true) -> Bool = match value {
    41u64 | 42u64 => enabled,
    _ => false,
}
skin Badge(flag: Bool = false) {
    let active = selected(value: 42u64)
    when active && (flag ? .hover : .pressed) { opacity: 0.5 }
    when .hover && false { opacity: 0.25 }
}
export component App() { row(skin: Badge()) }
"#;
    let mut db = QueryDb::default();
    let project = db
        .load_package_graph(&package(source), "app", None)
        .unwrap();
    let lut = db.theme_skin_lut(project.root).unwrap();
    let table = lut.states.values().next().unwrap();
    assert_eq!(table.pseudo_mask & 3, 3);
    for flag in [false, true] {
        for bits in 0..4 {
            let active = bits & if flag { 1 } else { 2 } != 0;
            let expected: &[(usize, bool)] = if active { &[(0, false)] } else { &[] };
            assert_eq!(
                table.row_for(usize::from(flag), bits),
                Some(expected),
                "{flag} {bits}"
            );
        }
    }
    verified(source);
}

#[test]
fn default_expressions_preserve_selection_and_formal_order() {
    let source = "@fret(1)\nexport enum Choice { A(Int), B(Int) }\nexport component App(v: Choice = Choice::A(17), out: Int = match v { .A(x) | .B(x) => x }) { row }\n";
    assert_eq!(
        default_digest(source),
        default_digest(&source.replace(".A(x) |", ".A(x) => x,"))
    );
    let named = "@fret(1)\nfn sub(a: Int, b: Int) -> Int = a - b\nexport component App(v: Int = 9, out: Int = sub(b: 2, a: v)) { row }\n";
    let positional = named.replace("b: 2, a: v", "v, 2");
    assert_eq!(default_digest(named), default_digest(&positional));
    let dags = |source| {
        let out = verified(source);
        support::Bundle::verify(out.fretb.as_deref().unwrap(), BundleRole::App, None)
            .require_section(SectionKind::FlatExprDag)
            .to_vec()
    };
    assert_eq!(dags(named), dags(&positional));
}

#[test]
fn duplicate_local_binders_point_at_the_first_identifier() {
    for decl in [
        "fn pick(dup: Int, dup: Int) -> Int = dup",
        "component Child(dup: Int, dup: Int) { row }",
        "skin Base(dup: Bool, dup: Bool) { opacity: 1.0 }",
        "component Child() { let (dup, (dup, dup)) = (1, (2, 3)); row }",
        "component Child() { let (dup, (y, dup)) = (1, (2, 3)); row }",
        "component Child() { for (dup, y), dup in [(1,2)] key y { row } }",
        "component Child(items: VirtualAdapter<Int>) { scroll_view(h: 80dp) { for dup, dup in @virtual(items, extent: 24dp) { row } } }",
        "component Child() { if let (dup, dup) = (1, 2) { row } }",
        "enum Pair { Both(left: Int, right: Int) }\ncomponent Child(v: Pair) { if let .Both(left: dup, right: dup) = v { row } }",
        "fn pick(v: (Int, Int)) -> Int = match v { (dup, dup) => dup }",
        "component Child() { match (1, 2) { (dup, dup) => { row } } }",
        "component Field() { row { slot edit(left: 1, right: 2) } }\ncomponent Child() { Field() { fill edit(dup, dup) { row } } }",
        "component Field() { row { slot edit(left: 1, right: 2) } }\ncomponent Child() { Field() { fill edit(left: dup, right: dup) { row } } }",
        "component Field() { row { slot edit(left: 1, right: 2) } }\ncomponent Child() { Field() { fill edit(dup, dup) => slot edit } }",
        "component Field() { event edit(left: Int, right: Int); row }\naction save() = \"save\"\ncomponent Child() { Field() { on edit(dup, dup) => emit save() } }",
    ] {
        let source = format!("@fret(1)\n{decl}\nexport component Main() {{ row }}");
        let parsed = fret_syntax::parse(&source);
        assert!(parsed.is_ok(), "{decl}: {:?}", parsed.diagnostics());
        let out = compile(&source);
        let mut spans = source
            .match_indices("dup")
            .map(|(i, _)| (i as u32, i as u32 + 3));
        let first = spans.next().unwrap();
        let count = if decl.contains("(dup, (dup, dup))") {
            2
        } else {
            1
        };
        let issues = out
            .diagnostics
            .iter()
            .filter(|d| d.code == "E207")
            .collect::<Vec<_>>();
        assert_eq!(issues.len(), count, "{decl}: {:?}", out.diagnostics);
        for issue in issues {
            assert_eq!(issue.span, spans.next(), "{decl}");
            assert_eq!(
                issue.related_spans.first().map(|r| r.span),
                Some(first),
                "{decl}"
            );
        }
        assert!(out.fretb.is_none());
    }
}

#[test]
fn poison_does_not_cascade_across_calls_joins_or_members() {
    for expr in [
        "(true + 1).foo.bar",
        "identity((true + 1)).foo",
        "true ? (true + 1) : 1",
        "contains((true + 1), 1)",
        "(true + 1)[0] + 1",
    ] {
        let source = format!(
            "@fret(1)\nfn identity<T>(v: T) -> T = v\nfn broken() -> Int = {expr}\nexport component Main() {{ row }}"
        );
        let out = compile(&source);
        let errors: Vec<_> = out
            .diagnostics
            .iter()
            .filter(|d| d.severity == fret_compiler::Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "{expr}: {errors:?}");
        assert_eq!(errors[0].code, "E205", "{expr}: {errors:?}");
        assert!(
            errors[0].message.contains("incompatible arithmetic"),
            "{expr}: {errors:?}"
        );
        assert!(out.fretb.is_none());
    }
}

#[test]
fn generic_component_layouts_follow_each_instantiation() {
    for calls in [
        r#"Wrap(x: 1); Wrap(x: "hello")"#,
        r#"Wrap(x: "hello"); Wrap(x: 1)"#,
    ] {
        verified(&format!(
            r#"@fret(1)
component Wrap<T>(x: T) {{
    let xs = [x]
    let record = {{ val: x }}
    let group = {{ items: xs }}
    col {{
        for item in xs key 0 {{ row }}
        for item in group.items key 0 {{ row }}
    }}
}}
export component Main() {{ col {{ {calls} }} }}"#
        ));
    }
}

#[test]
fn handlers_use_the_called_specialization_even_when_reused() {
    verified(
        r#"@fret(1)
component Source<T>(x: T) { event edit(T); row }
export component Main() {
    state count: Int = 0
    state label: String = ""
    col {
        Source(x: 1) { on edit(v) => set count = v + 1 }
        Source(x: "hello") { on edit(v) => set label = v }
        Source(x: 2) { on edit(v) => set count = v + 2 }
    }
}"#,
    );
}

#[test]
fn unresolved_nested_layouts_defer_to_expression_inference() {
    verified(
        "@fret(1)\nexport component Main() {
        let base = { a: 1 }
        let xs = [(1, base.missing)]
        let r = { pair: (1, base.missing) }
        row
    }",
    );
}

#[test]
fn diagnosed_operands_do_not_trigger_secondary_errors() {
    for (decl, message) in [
        (
            "fn broken() -> Int = lookup(true + 1, 0)",
            "incompatible arithmetic",
        ),
        (
            "extern readonly tab: KeyedTable<Int, Int>\ncomponent Broken() { let result = lookup(tab, true + 1); row }",
            "incompatible arithmetic",
        ),
        (
            "fn broken() -> List<Int> = (true + 1) ?? []",
            "incompatible arithmetic",
        ),
        (
            "struct Pair { a: Int, b: Int }\nfn broken() -> Pair = { ...(true + 1) }",
            "incompatible arithmetic",
        ),
        (
            r#"fn broken() -> Int = true ? 123[0] : "not_an_int""#,
            "indexing requires a list",
        ),
        (
            r#"fn broken() -> Int = true ? (1).missing : "hi""#,
            "unknown field",
        ),
        (r#"fn broken() -> Int = true ? [] : "hi""#, "list requires"),
        (
            r#"fn broken() -> Int = true ? lookup(1, 2) : "hi""#,
            "lookup expects a KeyedTable",
        ),
        (
            r#"fn broken() -> Int = true ? contains(1, 2) : "hi""#,
            "bounded lookup requires",
        ),
        (
            r#"fn broken() -> Int = match (true + 1) { (a, b) => (true ? a : "hi") }"#,
            "incompatible arithmetic",
        ),
        (
            r#"fn broken() -> Int = match (true + 1) { .A(a) => (true ? a : "hi") }"#,
            "incompatible arithmetic",
        ),
        (
            "enum Bad { A(Missing), B(Int) }\nfn broken(v: Bad) -> Int = match v { .A(x) | .B(x) => x }",
            "unknown type",
        ),
    ] {
        let source = format!("@fret(1)\n{decl}\nexport component Main() {{ row }}");
        let out = compile(&source);
        assert_eq!(out.diagnostics.len(), 1, "{decl}: {:?}", out.diagnostics);
        assert!(
            out.diagnostics[0].message.contains(message),
            "{decl}: {:?}",
            out.diagnostics
        );
        assert!(out.fretb.is_none());
    }
}

#[test]
fn duplicate_binders_respect_alternatives_wildcards_and_scopes() {
    for decl in [
        "enum E { A(Int), B(Int) }\nfn pick(v: E) -> Int = match v { .A(x) | .B(x) => x }",
        "fn f(_: Int, _: Int) -> Int = 1",
        "fn f(v: (Int, Int)) -> Int = match v { (_, _) => 1 }",
        "component Child() { let x = 1; row { let x = 2; row } }",
    ] {
        let out = verified(&format!(
            "@fret(1)\n{decl}\nexport component Main() {{ row }}"
        ));
        assert!(out.diagnostics.iter().all(|d| d.code != "E207"));
    }
    for (ty, pattern) in [
        ("E", ".A(x) | .B(x, x)"),
        ("(Int, E)", "(x, .A(x) | .B(x))"),
    ] {
        let source = format!(
            "@fret(1)\nenum E {{ A(Int), B(Int) }}\nfn pick(v: {ty}) -> Int = match v {{ {pattern} => x }}\nexport component Main() {{ row }}"
        );
        let out = rejected(&source, "E207");
        assert_eq!(
            out.diagnostics.iter().filter(|d| d.code == "E207").count(),
            1,
            "{source}: {:?}",
            out.diagnostics
        );
    }
}
