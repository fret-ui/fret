#![forbid(unsafe_code)]
use fret_compiler::hir::{wire_table::CONTROLLERS, *};
use fret_compiler::query::{
    FileId, FrontendStatus, Manifest, PackageId, QueryDb, QueryError, QueryKind as Q,
};
use fret_syntax::{GreenCursor, GreenElementRef, parse};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

fn collect(dir: &Path, paths: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, paths)
        } else if path.extension().is_some_and(|e| e == "fret") {
            paths.push(path)
        }
    }
}
fn walk(n: GreenCursor<'_>) -> usize {
    n.children_with_tokens()
        .map(|e| match e {
            GreenElementRef::Node(child) => walk(child),
            GreenElementRef::Token(t) => t.text().len(),
        })
        .sum()
}
#[test]
fn registry_corpus() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registries");

    let mut package_items = 0;
    let mut paths = Vec::new();
    collect(&root, &mut paths);
    paths.sort();
    for dir in [
        "fret-ui-app",
        "fret-ui-studio",
        "fret-ui-game",
        "fret-ui-icons",
        "recipes/hud",
        "stories",
    ] {
        assert!(
            paths.iter().any(|p| p.starts_with(root.join(dir))),
            "missing {dir}"
        );
    }
    let (mut items, mut nodes, mut exprs, mut bytes, mut allocations, mut retained, mut peak) =
        (0, 0, 0, 0, 0, 0, 0);
    for path in &paths {
        let source = fs::read_to_string(path).unwrap();
        let parsed = parse(&source);
        assert!(parsed.is_ok(), "{path:?} {:?}", parsed.diagnostics());
        let cursor =
            allocation_counter::measure(|| assert_eq!(walk(parsed.cursor()), source.len()));
        assert_eq!(cursor.count_total, 0, "{path:?}");
        let mut result = None;
        let stats = allocation_counter::measure(|| {
            result = Some(lower(parsed.cursor()).unwrap_or_else(|_| panic!("{path:?}")))
        });
        let module = result.unwrap();
        module
            .validate()
            .unwrap_or_else(|_| panic!("invalid {path:?}"));
        assert!(!module.source_map.is_empty(), "{path:?}");

        assert_eq!(
            module.items.items().len(),
            parsed
                .cursor()
                .children()
                .filter(|n| n.kind() != fret_syntax::SyntaxKind::FretHeader)
                .count()
        );
        package_items += module
            .items
            .items()
            .values()
            .iter()
            .filter(|h| h.visibility == Visibility::Package)
            .count();
        items += module.items.items().len();
        for (id, _) in module.items.items().iter() {
            let b = module.hir.body(id).unwrap();
            assert!(!b.stmts().contains(&HirStmt::Error));
            assert!(!b.exprs().values().contains(&HirExpr::Error));
            assert!(!b.types().values().contains(&HirType::Error));
            assert!(!b.patterns().values().contains(&HirPattern::Error));
            nodes += b.nodes().len();
            exprs += b.exprs().len();
            for (expr, _) in b.exprs().iter() {
                let span = module.source_map.range(id, expr).unwrap();
                assert!(source.get(span.start as usize..span.end as usize).is_some());
            }
        }
        bytes += stats.bytes_total;
        allocations += stats.count_total;
        retained += stats.bytes_current;
        peak = peak.max(stats.bytes_max);
    }

    println!(
        "files={} items={items} nodes={nodes} exprs={exprs} cursor_allocs=0 lower_allocs={allocations} total_bytes={bytes} retained_sum_bytes={retained} peak_file_bytes={peak} expr_size={} node_size={}",
        paths.len(),
        size_of::<HirExpr>(),
        size_of::<HirNode>()
    );
    assert!(
        package_items >= 160,
        "expected official export(package) items, got {package_items}"
    );
    assert!(
        paths.len() >= 258,
        "expected full official registry corpus, got {}",
        paths.len()
    );
    assert!(
        items >= 3100 && nodes >= 5000,
        "unexpected corpus size: items={items}, nodes={nodes}"
    );
    let file_count = u64::try_from(paths.len()).unwrap();
    // Enforce tight per-file Arena HIR memory & allocation ceilings across growing registries.
    assert!(
        retained <= i64::try_from(file_count * 25_000).unwrap(),
        "retained {retained} B exceeded 25,000 B/file budget across {} files",
        paths.len()
    );
    assert!(
        allocations <= file_count * 100,
        "allocations {allocations} exceeded 100 allocs/file budget across {} files",
        paths.len()
    );
}
#[test]
fn controller_schema_matches_runtime() {
    use fret_base::{CONTROL_SPECS, CONTROL_TAGS};
    assert_eq!(CONTROLLERS.len(), 50);
    assert_eq!(CONTROLLERS.len(), CONTROL_TAGS.len());
    assert_eq!(CONTROLLERS.len(), CONTROL_SPECS.len());
    for (i, spec) in CONTROLLERS.iter().enumerate() {
        let runtime = &CONTROL_SPECS[i];
        assert_eq!(spec.id.0 as usize, i + 1);
        assert_eq!(spec.tag, CONTROL_TAGS[i].tag);
        assert_eq!(spec.tag, runtime.tag);
        assert_eq!(spec.roles.len(), runtime.parts.len());
        let constraints = CONTROL_TAGS[i].parts();
        assert_eq!(constraints.len(), spec.roles.len());
        for (j, (role, part)) in spec.roles.iter().zip(runtime.parts).enumerate() {
            let wire = WireRole::from_ids(spec.id.0, (j + 1) as u8).unwrap();
            assert_eq!(wire, role.wire);
            assert_eq!(WireRole::lookup(spec.name, role.nominal), Some(wire));
            let constraint = &constraints[j];
            assert_eq!(role.name, constraint.name);
            assert_eq!(role.max_count.map(usize::from), constraint.max_count);
            assert_eq!(
                constraint.min_count,
                usize::from(matches!(
                    role.cardinality,
                    wire_table::Cardinality::One | wire_table::Cardinality::OneOrMore
                ))
            );
            assert_eq!(
                role.paired_role
                    .map(|p| spec.roles[usize::from(p.0) - 1].name),
                constraint.paired_key
            );
            assert_eq!(constraint.required_when, part.required_when);
            assert_eq!(constraint.placement, part.placement);
            assert_eq!(constraint.role, part.role);
            assert_eq!(constraint.routes, role.routes);
            assert!(!constraint.live_bindings);
            assert_eq!(role.name, part.name);
            assert_eq!(
                format!("{:?}", role.placement),
                format!("{:?}", part.placement)
            );
            assert_eq!(
                format!("{:?}", role.cardinality),
                format!("{:?}", part.cardinality)
            );
            assert_eq!(format!("{:?}", role.ownership), format!("{:?}", part.role));
            assert_eq!(role.routes, part.routes);
            assert_eq!(part.required_when, None);
            assert_eq!(
                role.projected,
                runtime
                    .projections
                    .iter()
                    .any(|p| p.part == Some(part.id()))
            );
        }
    }
    assert_eq!(
        CONTROLLERS.iter().map(|c| c.roles.len()).sum::<usize>(),
        226
    );
    // Pin root and part projection order, semantics, pseudo-state bits and output keys.
    let mut bytes = Vec::new();
    for spec in CONTROL_SPECS.iter() {
        bytes.extend_from_slice(format!("{:?}", spec.projections).as_bytes());
    }
    assert_eq!(fret_compiler::blake3_64(&bytes), 398783785443375029);
    for (c, r) in [(0, 0), (1, 0), (0, 1), (30, 1), (255, 1), (26, 7)] {
        assert!(WireRole::from_ids(c, r).is_none());
    }
    assert_eq!(WireRole::lookup("Tabs", "Panel"), WireRole::from_ids(26, 3));
}

#[test]
fn checked_arena_bounds_and_owner() {
    let mut a = Arena::default();
    let mut b = Arena::default();
    let id = a.alloc(10).unwrap();
    assert_eq!(b.get(id), None);
    b.alloc(20).unwrap();
    let owned = a.qualify(id).unwrap();
    assert_eq!(a.resolve(&owned), Some(&10));
    assert_eq!(b.resolve(&owned), None);
    let range = a.extend(&[2, 3]).unwrap();
    assert_eq!(a.slice(range), Some([2, 3].as_slice()));
    assert_eq!(b.slice(range), None);
    for (start, len) in [(u32::MAX, 1), (1, u32::MAX), (2, 2), (4, 0)] {
        assert!(a.range(start, len).is_none());
    }
}

const LIB: FileId = FileId::new(1);
const APP: FileId = FileId::new(2);
const LIB_SRC: &str = "@fret(1)\nfn helper(x: Int) -> Int = x + 1\nexport component Label(title: String) { text(title) }";
const APP_SRC: &str =
    "@fret(1)\nimport { Label } from \"lib\"\ncomponent App() { Label(title: \"hello\") }";
fn session(cap: usize, source: &str) -> QueryDb {
    let mut db = QueryDb::new(cap);
    db.set_source(LIB, source.into());
    db.set_source(APP, APP_SRC.into());
    db.set_manifest(APP, [("lib".into(), LIB)].into());
    db
}
#[test]
fn private_edits_cut_off_consumers_but_refresh_body_and_spans() {
    let mut db = session(64, LIB_SRC);
    let summary = db.module_summary(APP).unwrap();
    let tree = db.item_tree(LIB).unwrap();
    let before = db.lower_hir(LIB).unwrap();
    let spans = db.source_map(LIB).unwrap();
    let comment = LIB_SRC.replace("fn helper", "// a comment\nfn helper");
    let implementation = comment.replace("+ 1", "+ 200");
    for (source, same_hir) in [(&comment, true), (&implementation, false)] {
        db.set_source(LIB, source.clone().into());
        db.reset_stats();
        let next = db.module_summary(APP).unwrap();
        assert!(Arc::ptr_eq(&summary, &next));
        assert!(Arc::ptr_eq(&tree, &db.item_tree(LIB).unwrap()));
        for kind in [Q::InterfaceHash, Q::Imports, Q::ModuleSummary] {
            let stats = db.stats(kind);
            assert_eq!(stats.recomputes, 0, "{kind:?}");
            assert!(stats.early_cutoffs >= 1, "{kind:?}");
        }
        assert_eq!(db.stats(Q::Parse).recomputes, 1);
        assert_ne!(spans, db.source_map(LIB).unwrap());
        let hir = db.lower_hir(LIB).unwrap();
        let id = tree.items().iter().nth(1).unwrap().0;
        assert!(Arc::ptr_eq(
            before.shared(id).unwrap(),
            hir.shared(id).unwrap()
        ));
        assert_eq!(before == hir, same_hir);
    }
    db.set_source(
        LIB,
        implementation
            .replace("title: String", "title: String?")
            .into(),
    );
    db.reset_stats();
    assert_ne!(summary, db.module_summary(APP).unwrap());
    assert_eq!(db.stats(Q::ModuleSummary).recomputes, 1);
}
#[test]
fn cold_warm_evicted_and_incremental_agree() {
    let mut db = session(64, LIB_SRC);
    let cold = db.module_summary(APP).unwrap();
    assert_eq!(cold, db.module_summary(APP).unwrap());
    assert!(db.stats(Q::ModuleSummary).hits > 0);
    db.evict_lru(0);
    assert_eq!(db.memo_count(), 0);
    assert!(db.stats(Q::ModuleSummary).evictions > 0);
    assert_eq!(cold, db.module_summary(APP).unwrap());
    for capacity in [0, 1, 4, 64] {
        let mut db = session(capacity, LIB_SRC);
        for source in [
            LIB_SRC.to_owned(),
            LIB_SRC.replace("+ 1", "- 3"),
            LIB_SRC.replace("String", "String?"),
            LIB_SRC.to_owned(),
        ] {
            db.set_source(LIB, source.clone().into());
            let mut fresh = session(64, &source);
            assert_eq!(fresh.module_summary(APP), db.module_summary(APP));
            assert_eq!(fresh.item_tree(LIB), db.item_tree(LIB));
            assert_eq!(fresh.lower_hir(LIB), db.lower_hir(LIB));
            assert_eq!(fresh.source_map(LIB), db.source_map(LIB));
            assert!(db.memo_count() <= capacity);
        }
    }
}
#[test]
fn cycles_and_missing_inputs_recover_and_edges_are_replaced() {
    let mut db = session(64, LIB_SRC);
    db.module_summary(APP).unwrap();
    db.set_source(LIB, "@fret(1)\nimport \"app\"".into());
    assert!(matches!(
        db.module_summary(APP),
        Err(QueryError::MissingImport(LIB, _))
    ));
    db.set_manifest(LIB, [("app".into(), APP)].into());
    assert!(
        matches!(db.module_summary(APP),Err(QueryError::Cycle(path)) if path.first()==path.last() && path.len()==3)
    );
    db.set_source(APP, "@fret(1)\ncomponent App() { row }".into());
    assert!(db.module_summary(APP).unwrap().imports.is_empty());
    db.set_source(LIB, LIB_SRC.into());
    db.reset_stats();
    db.module_summary(APP).unwrap();
    assert_eq!(db.stats(Q::Parse).recomputes, 0);
}

fn checked(source: &str) -> Lowered {
    let parsed = parse(source);
    assert!(parsed.is_ok(), "{source}\n{:?}", parsed.diagnostics());
    let lowered = lower(parsed.cursor()).unwrap();
    lowered.validate().unwrap();
    lowered
}

#[test]
fn only_public_contracts_affect_the_interface() {
    let text = r#"@fret(1)
fn helper(x: Int) -> Int = x + 1
skin Private { opacity: 0.3 }
export component Panel(title: String = "abc") {
    event click(value: Bool)
    out ready: Bool = false
    row(gap: 2dp) as export part panel: Skin<Paint> { slot caption }
}
export { Button as Primary } from "buttons"
"#;
    let original = checked(text);
    assert_eq!(original.items.external_surface().count(), 2);
    assert_eq!(original.items.imports().next().unwrap().1, "buttons");
    for (from, to) in [
        ("+ 1", "+ 2"),
        ("0.3", "0.8"),
        ("2dp", "9dp"),
        ("false", "true"),
        ("fn helper", "// 🦀\nfn helper"),
    ] {
        assert_eq!(
            original.items,
            checked(&text.replace(from, to)).items,
            "{from}"
        );
    }
    assert_eq!(
        original.items.local_decl_fingerprint(),
        checked(&text.replace("helper", "different"))
            .items
            .local_decl_fingerprint()
    );
    for (from, to) in [
        ("abc", "def"),
        ("click", "activate"),
        ("caption", "label"),
        ("ready", "enabled"),
        ("Paint", "Motion"),
        ("Primary", "Secondary"),
        ("buttons", "other"),
    ] {
        assert_ne!(
            original.items.local_decl_fingerprint(),
            checked(&text.replace(from, to))
                .items
                .local_decl_fingerprint(),
            "{from}"
        );
    }
}

#[test]
fn manifest_rebinding_replaces_real_reads() {
    let mut db = session(64, LIB_SRC);
    let other = FileId::new(3);
    db.set_source(other, LIB_SRC.replace("Label", "Other").into());
    let first = db.module_summary(APP).unwrap();
    db.set_manifest(APP, [("lib".into(), other)].into());
    let rebound = db.module_summary(APP).unwrap();
    assert_ne!(first, rebound);
    assert_eq!(rebound.imports[0].0, other);
    db.reset_stats();
    db.set_source(LIB, LIB_SRC.replace("Label", "Third").into());
    assert_eq!(rebound, db.module_summary(APP).unwrap());
    assert_eq!(db.stats(Q::Parse).recomputes, 0);
    let rev = db.revision();
    db.set_source(APP, APP_SRC.into());
    assert_eq!(db.revision(), rev);
}

#[test]
fn public_reexports_propagate_changes_through_the_intermediate_file() {
    let upstream = FileId::new(3);
    let mut db = session(64, "@fret(1)\nexport { Label } from \"upstream\"");
    db.set_manifest(LIB, [("upstream".into(), upstream)].into());
    db.set_source(upstream, LIB_SRC.into());
    let before = db.module_summary(APP).unwrap();
    db.set_source(upstream, LIB_SRC.replace("+ 1", "+ 2").into());
    db.reset_stats();
    assert_eq!(before, db.module_summary(APP).unwrap());
    assert_eq!(db.stats(Q::ModuleSummary).recomputes, 0);
    db.set_source(upstream, LIB_SRC.replace("String", "String?").into());
    assert_ne!(before, db.module_summary(APP).unwrap());
}
#[test]
fn hir_is_detached_from_syntax_storage() {
    let module = checked("@fret(1)\ncomponent Foo() { row { slot } }");
    module.validate().unwrap();
    for dir in ["hir", "query"] {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(dir);
        for entry in fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|x| x != "rs")
                || matches!(
                    path.file_name().unwrap().to_str(),
                    Some("lower.rs" | "frontend.rs")
                )
            {
                continue;
            }
            let s = fs::read_to_string(&path).unwrap();
            for forbidden in [
                "SyntaxNode",
                "SyntaxKind",
                "GreenNode",
                "GreenCursor",
                "GreenToken",
                "SyntaxToken",
                "SyntaxElement",
                "fret_syntax::Parse",
                "GreenElement",
            ] {
                assert!(!s.contains(forbidden), "{path:?} leaks {forbidden}");
            }
            if path.ends_with("model.rs") || path.ends_with("item_tree.rs") {
                assert!(!s.contains("TextRange"));
            }
        }
    }
}
fn body(module: &Lowered) -> &BodyHir {
    module.hir.bodies()[0].as_ref()
}
fn component(content: &str) -> Lowered {
    checked(&format!("@fret(1)\ncomponent Sample() {{ {content} }}"))
}
#[test]
fn delimiter_states_and_directive_placement_survive_lowering() {
    use Presence::*;
    for (text, actuals, braces) in [
        ("Panel", Absent, Absent),
        ("Panel()", Empty, Absent),
        ("Panel() {}", Empty, Empty),
        ("Panel { row }", Absent, NonEmpty),
        ("Panel(a: true) {}", NonEmpty, Empty),
    ] {
        let m = component(text);
        let node = body(&m).nodes().values().last().unwrap();
        assert_eq!((node.actuals, node.body), (actuals, braces));
    }
    for (s, expected) in [
        (
            "frame(w: 100px, @flip(duration: 100ms))",
            Container::InsideActuals,
        ),
        (
            "frame(w: 100px) @flip(duration: 100ms)",
            Container::TrailingDirective,
        ),
    ] {
        let m = component(s);
        assert_eq!(body(&m).attachments().values()[0].container, expected);
    }
    for (s, kind) in [
        ("Panel { export on {} }", ForwardKind::Event),
        ("Panel { export part {} }", ForwardKind::Part),
    ] {
        let m = component(s);
        assert!(body(&m).stmts().iter().any(
            |s| matches!(s,HirStmt::Control(Control::ExportGroup(k),b) if *k==kind&&b.is_empty())
        ));
    }
    for (args, explicit) in [("", false), ("()", true)] {
        let m = component(&format!(
            "Panel(value: .id{args}) {{ fill error{} => slot }}",
            if explicit { "(x)" } else { "" }
        ));
        assert!(body(&m).exprs().values().iter().any(|e|matches!(e,HirExpr::DotMember{has_argument_list,args,..} if *has_argument_list==explicit &&args.is_empty())));
        assert_eq!(body(&m).forwards().values()[0].has_binder_list, explicit);
    }
}
#[test]
fn delegated_names_payload_fallback_and_duplicate_anchors() {
    for (s, inner, outer, explicit) in [
        ("fill => slot", None, None, false),
        ("fill error => slot", Some("error"), Some("error"), false),
        ("fill => slot outer", None, Some("outer"), true),
        (
            "fill error => slot outer",
            Some("error"),
            Some("outer"),
            true,
        ),
        (
            "fill error(x) => slot error(value: x, anchor: true, anchor: true) { row }",
            Some("error"),
            Some("error"),
            true,
        ),
    ] {
        let m = component(&format!("Panel {{ {s} }}"));
        let b = body(&m);
        let f = b.forwards().values()[0];
        assert_eq!(f.kind, ForwardKind::Slot);
        assert_eq!(f.inner.and_then(|n| b.text(n)), inner);
        assert_eq!(f.effective_outer.and_then(|n| b.text(n)), outer);
        assert_eq!(f.explicit_outer, explicit);
        let id = m.items.items().iter().next().unwrap().0;
        assert_eq!(m.source_map.anchors(id, Anchor::SlotDelegation).count(), 1);
        if s.contains("anchor") {
            assert_eq!(b.nodes().len(), 2);
            assert_eq!(
                b.stmts()
                    .iter()
                    .filter(|s| matches!(s,HirStmt::Label(n) if b.text(*n)==Some("anchor")))
                    .count(),
                2
            );
            assert_eq!(b.block(f.payload).unwrap().len(), 2);
        }
    }
}
#[test]
fn capability_names_spans_and_unresolved_guards() {
    let src = r#"@fret(1)
export component Panel(inout! active: Bool, inout relay: Bool?, inout value: Bool = false, ...root: Props<Layout, Paint, Unknown, Paint>) wraps headless::Tabs::Panel {
 row(...root) @theme(apply: dark) as export part panel: Skin<Paint> @deprecated(note: "old") {
 export on { change, click = press }
 export part { caption: Skin<Typography> }
 fill inner => slot outer
 }
}
export skin Tone {
 when .hover && !.disabled { when .high_contrast { opacity: 0.5 } }
 when .disabled { opacity: 0.2 }
 when .first_item { opacity: 1 }
}"#;
    let m = checked(src);
    let b = body(&m);
    let p = b.params().values();
    assert_eq!(p[0].inout, Some(InoutMode::Required));
    assert_eq!(p[1].inout, Some(InoutMode::PureRelay));
    assert!(matches!(p[2].inout, Some(InoutMode::LocalState(_))));
    assert_eq!(p[3].inout, None);
    assert!(b.stmts().iter().any(
        |s| matches!(s,HirStmt::Wraps(_,Some(w)) if Some(*w)==WireRole::lookup("Tabs","Panel"))
    ));
    assert_eq!(
        b.attachments()
            .values()
            .iter()
            .filter(|a| matches!(a.kind, AttachmentKind::ThemeApply(_)))
            .count(),
        1
    );
    assert!(
        b.attrs()
            .values()
            .contains(&HirAttr::Spread(SpreadCaps::Whole))
    );
    assert_eq!(b.forwards().len(), 4);
    let part = b.parts().values()[0];
    assert!(part.exported);
    assert!(matches!(b.block(part.suffixes), Some([HirStmt::Suffix(_)])));
    let caps = p[3].caps.unwrap().get(b.caps().values()).unwrap();
    assert_eq!(
        caps.iter()
            .map(|c| b.text(c.name).unwrap())
            .collect::<Vec<_>>(),
        ["Layout", "Paint", "Unknown", "Paint"]
    );
    let id = m.items.items().iter().next().unwrap().0;
    for (i, cap) in b.caps().iter() {
        let r = m.source_map.range(id, i).unwrap();
        assert_eq!(
            b.text(cap.name),
            Some(&src[r.start as usize..r.end as usize])
        );
    }
    let spans = |kind| {
        m.source_map
            .anchors(id, kind)
            .map(|r| &src[r.start as usize..r.end as usize])
            .collect::<Vec<_>>()
    };
    assert!(spans(Anchor::Key).contains(&"panel"));
    assert!(spans(Anchor::Modifier).contains(&"!"));
    assert_eq!(spans(Anchor::Spread), ["...root"]);
    assert_eq!(spans(Anchor::Actuals), ["(...root)"]);
    assert_eq!(spans(Anchor::NodeBody).len(), 1);
    let skin = m.hir.bodies()[1].as_ref();
    let effects = skin.block(skin.skins().values()[0].effects).unwrap();
    let [HirStmt::Rule(a), HirStmt::Rule(_), HirStmt::Rule(_)] = effects else {
        panic!()
    };
    assert!(matches!(
        skin.block(skin.rules().get(*a).unwrap().effects),
        Some([HirStmt::Rule(_)])
    ));
    assert!(
        skin.candidates()
            .iter()
            .any(|c| c.hint == TermCandidate::FutureState)
    );
}
#[test]
fn frozen_syntax_matches_token_stream_and_ancestor_correspondence() {
    let src = "@fret(1)\nexport component Sample(values: List<Int> = [1, 2]) { if true { for x in values key x { row } } }";
    let m = checked(src);
    let b = body(&m);
    // The production ROM unit suite compares these sites to hash_syntax.
    for site in [
        DigestSite::Loop,
        DigestSite::LoopHeader,
        DigestSite::Default,
        DigestSite::Ancestor,
    ] {
        assert_eq!(b.digests().iter().filter(|d| d.site == site).count(), 1);
    }
    assert!(
        b.exact()
            .iter()
            .any(|d| matches!(d, ExactDigest::Correspondence(..)))
    );
    let trailing = checked(&src.replace("2]", "2,]"));
    assert_ne!(b.digests(), body(&trailing).digests());
    assert_ne!(b.exact(), body(&trailing).exact());
    assert_eq!(
        b.digests(),
        body(&checked(&src.replace("1, 2", "1, /*gap*/ 2"))).digests()
    );
    let virtual_loop = component("for item in @virtual(items, extent: 24dp) { frame }");
    assert_eq!(body(&virtual_loop).digests().len(), 2);
    assert_eq!(
        body(&virtual_loop).attachments().values()[0].container,
        Container::LoopSource
    );
    let choreo = component(
        "choreography flow(active) { from true -> false { &marker { transition .x duration: 160ms } } }",
    );
    assert_eq!(body(&choreo).digests()[0].site, DigestSite::Choreography);
}
#[test]
fn resolved_inputs_cover_reachable_values_types_root_and_aliases() {
    fn signature(src: &str) -> fret_compiler::query::InterfaceHash {
        let mut db = QueryDb::default();
        db.set_source(LIB, format!("@fret(1)\n{src}").into());
        db.interface_hash(LIB).unwrap()
    }
    let src = "const first: Int = 7\nconst offset: Int = 1 + 2\nfn adjust(value: Int) -> Int = value + offset\nexport fn shifted(first: Int, second: Int = adjust(first)) -> Int = second";
    assert_eq!(signature(src), signature(&src.replace("= 7", "= 9")));
    for (from, to) in [("1 + 2", "1 + 3"), ("value + offset", "value - offset")] {
        assert_ne!(signature(src), signature(&src.replace(from, to)));
    }
    let src = "enum Tone { Quiet, Loud }\nstruct Options { tone: Tone; title: String }\nexport component Panel(options: Options, ...root: Props<Layout>) { grid(...root) { export on click = press; export part panel = label; slot content } }";
    for (from, to) in [
        ("Loud", "Bright"),
        ("String", "String?"),
        ("grid", "row"),
        ("press", "tap"),
        ("label", "caption"),
        ("content", "footer"),
        (" } }", " }; frame }"),
    ] {
        assert_ne!(signature(src), signature(&src.replace(from, to)), "{from}");
    }
    let pair = "export component Pair<A, B>(left: A, right: B) { frame }";
    assert_eq!(
        signature(pair),
        signature("export component Pair<T, U>(left: T, right: U) { frame }")
    );
    assert_ne!(
        signature(pair),
        signature(&pair.replace("<A, B>", "<B, A>"))
    );
    let m = checked(
        "@fret(1)\nexport tokens AppTokens as app { gap: Length = 2dp }\nlet (a, b) = (1, 2)\nimport { Panel as P } from \"src\"\nexport import \"design\" as ui",
    );
    let names: Vec<_> = m
        .items
        .items()
        .iter()
        .map(|(id, _)| {
            m.items
                .binders(id)
                .unwrap()
                .iter()
                .map(|b| m.items.text(b.name).unwrap())
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(
        names,
        [
            vec!["AppTokens", "app"],
            vec!["a", "b"],
            vec!["P"],
            vec!["ui"]
        ]
    );
    assert_eq!(
        m.items
            .imports()
            .map(|(i, _)| m.items.import(i).unwrap().selection)
            .collect::<Vec<_>>(),
        [ImportSelection::Selective, ImportSelection::Namespace]
    );
}
#[test]
fn package_and_normal_imports_propagate_only_selected_contracts() {
    let leaf = FileId::new(3);
    let mut db = QueryDb::new(128);
    let src = "@fret(1)\nexport enum Tone { Quiet, Loud }\nexport type Extra = Bool";
    db.set_source(leaf, src.into());
    db.set_source(
        LIB,
        "@fret(1)\nimport { Tone as Shade } from \"model\"\nexport struct Options { value: Shade }"
            .into(),
    );
    db.set_source(
        APP,
        "@fret(1)\nimport { Options } from \"lib\"\nexport component App(opts: Options) { row }"
            .into(),
    );
    db.set_manifest(APP, [("lib".into(), LIB)].into());
    db.set_manifest(LIB, [("model".into(), leaf)].into());
    let old = db.interface_hash(APP).unwrap();
    db.set_source(leaf, src.replace("Loud", "Bright").into());
    assert_ne!(old, db.interface_hash(APP).unwrap());
    db.set_source(
        LIB,
        "@fret(1)\nexport { Tone as Options } from \"model\"".into(),
    );
    db.set_source(leaf, src.into());
    let reexport = db.module_summary(APP).unwrap();
    db.reset_stats();
    db.set_source(leaf, src.replace("Bool", "Int").into());
    assert!(Arc::ptr_eq(&reexport, &db.module_summary(APP).unwrap()));
    assert_eq!(db.stats(Q::Imports).recomputes, 1);
    assert_eq!(db.stats(Q::ModuleSummary).recomputes, 0);
    db.set_source(
        leaf,
        src.replace("export enum", "export(package) enum").into(),
    );
    let tree = db.item_tree(leaf).unwrap();
    assert_eq!(tree.external_surface().count(), 1);
    assert_eq!(tree.package_surface().count(), 2);
    assert_eq!(
        db.module_summary(APP),
        Err(QueryError::Visibility {
            file: leaf,
            name: "Tone".into()
        })
    );
    db.set_source(
        LIB,
        r#"@fret(1)
import { Tone } from "model"
export struct Options { value: Tone }"#
            .into(),
    );
    let local = db.module_summary(APP).unwrap();
    db.set_manifest(leaf, Manifest::new(PackageId::new(1), Default::default()));
    let foreign = db.module_summary(APP).unwrap();
    assert_ne!(local, foreign);
    db.set_source(leaf, src.into());
    assert_ne!(foreign, db.module_summary(APP).unwrap());
}
#[test]
fn iterative_chains_and_diamonds_are_cache_independent() {
    for count in [124, 125, 128, 129] {
        let mut db = QueryDb::new(2048);
        let file = FileId::new;
        for i in 0..count {
            if i == count - 1 {
                db.set_source(file(i), LIB_SRC.into());
            } else {
                db.set_source(file(i), "@fret(1)\nexport { Label } from \"next\"".into());
                db.set_manifest(file(i), [("next".into(), file(i + 1))].into());
            }
        }
        let cold = db.module_summary(file(0)).unwrap();
        for retain in [0, 1, 4, 127, 531] {
            db.evict_lru(retain);
            assert_eq!(cold, db.module_summary(file(0)).unwrap());
        }
        db.evict_lru(0);
        db.module_summary(file(count - 1)).unwrap();
        assert_eq!(cold, db.module_summary(file(0)).unwrap());
        db.evict_lru(0);
        for i in (1..count).rev() {
            db.module_summary(file(i)).unwrap();
        }
        assert_eq!(cold, db.module_summary(file(0)).unwrap());
        db.set_source(file(count - 1), LIB_SRC.replace("String", "String?").into());
        assert_ne!(cold, db.module_summary(file(0)).unwrap());
    }
    for cap in [0, 1, 4] {
        let mut db = QueryDb::new(cap);
        let f = FileId::new;
        db.set_source(f(39), LIB_SRC.into());
        for i in (0..39).step_by(3) {
            db.set_source(f(i), "@fret(1)\nimport \"a\"\nimport \"b\"".into());
            db.set_manifest(
                f(i),
                [("a".into(), f(i + 1)), ("b".into(), f(i + 2))].into(),
            );
            for side in [i + 1, i + 2] {
                db.set_source(f(side), "@fret(1)\nimport \"child\"".into());
                db.set_manifest(f(side), [("child".into(), f(i + 3))].into());
            }
        }
        db.module_summary(f(0)).unwrap();
        for q in [Q::Imports, Q::Selection, Q::Lower, Q::Parse] {
            assert_eq!(db.stats(q).recomputes, 40, "{q:?} cap={cap}");
        }
        assert!(db.memo_count() <= cap);
    }
}
#[test]
fn stable_item_keys_and_equal_length_owner_checks() {
    let source = (0..100)
        .map(|i| format!("component Widget{i}() {{ text(\"hello\") }}\n"))
        .collect::<String>();
    let mut db = QueryDb::new(64);
    db.set_source(LIB, format!("@fret(1)\n{source}").into());
    let before_snap = db.module_snapshot(LIB).unwrap();
    let before = db.lower_hir(LIB).unwrap();
    let old = db.item_tree(LIB).unwrap();
    db.set_source(
        LIB,
        format!("@fret(1)\nconst inserted: Int = 1\n{source}").into(),
    );
    let after = db.lower_hir(LIB).unwrap();
    let new = db.item_tree(LIB).unwrap();
    assert_eq!(new.items().len(), 101);
    assert!(after.shared(new.items().iter().next().unwrap().0).is_none());
    for ((i, a), (j, b)) in old.items().iter().zip(new.items().iter().skip(1)) {
        assert_eq!(a.key, b.key);
        assert!(Arc::ptr_eq(
            before.shared(i).unwrap(),
            after.shared(j).unwrap()
        ));
    }
    let mut it = old.items().iter();
    let (a, ha) = it.next().unwrap();
    let (b, hb) = it.next().unwrap();
    let lhs = before.body(a).unwrap();
    let rhs = before.body(b).unwrap();
    assert_eq!(lhs.exprs().len(), rhs.exprs().len());
    let owner = OwnerId::new(LIB, ha.key);
    let e = owner
        .qualify(&before_snap, lhs.exprs().iter().next().unwrap().0)
        .unwrap();
    assert!(e.resolve(&before_snap).is_some());
    assert_eq!(
        OwnerId::new(APP, ha.key).qualify(&before_snap, lhs.exprs().iter().next().unwrap().0),
        None
    );
    let other_snap = ModuleSnapshot::new(APP, Arc::new(checked(&format!("@fret(1)\n{source}"))));
    assert_eq!(e.resolve(&other_snap), None);
    let _ = hb;
}
#[test]
fn manifest_projection_removals_and_strict_status() {
    let mut db = session(64, LIB_SRC);
    let first = db.module_summary(APP).unwrap();
    db.reset_stats();
    db.set_manifest(APP, [("lib".into(), LIB), ("unused".into(), APP)].into());
    assert!(Arc::ptr_eq(&first, &db.module_summary(APP).unwrap()));
    assert_eq!(db.stats(Q::Imports).recomputes, 0);
    let rev = db.revision();
    db.remove_manifest(APP);
    db.remove_manifest(APP);
    assert_eq!(db.revision(), rev + 1);
    assert!(matches!(
        db.module_summary(APP),
        Err(QueryError::MissingImport(APP, _))
    ));
    db.set_manifest(APP, [("lib".into(), LIB)].into());
    db.remove_source(LIB);
    db.remove_source(LIB);
    assert_eq!(db.revision(), rev + 3);
    assert_eq!(db.module_summary(APP), Err(QueryError::MissingSource(LIB)));
    for (s, status) in [
        ("@fret(99)".to_string(), FrontendStatus::UnsupportedVersion),
        (
            "@fret(1)\ncomponent Partial( {".into(),
            FrontendStatus::Recovered,
        ),
        (
            "x".repeat(8 * 1024 * 1024 + 1),
            FrontendStatus::BudgetExceeded,
        ),
    ] {
        db.set_source(LIB, s.into());
        assert_eq!(db.frontend_status(LIB), Ok(status));
        assert!(!db.diagnostics(LIB).unwrap().is_empty());
        assert_eq!(
            db.module_summary(APP),
            Err(QueryError::Frontend(LIB, status))
        );
        assert!(db.item_tree(LIB).is_err());
        assert!(db.interface_hash(LIB).is_err());
    }
    db.set_source(LIB, LIB_SRC.into());
    assert_eq!(db.frontend_status(LIB), Ok(FrontendStatus::Valid));
    assert_eq!(first, db.module_summary(APP).unwrap());
}
#[test]
fn record_sizes() {
    macro_rules! sizes{($($x:ty),*)=>{$(println!("{} {}",stringify!($x),size_of::<$x>());)*}}
    sizes!(
        ArenaError,
        Handle<HirExpr>,
        Slice<HirArg>,
        Qualified<'_, HirExpr>,
        Arena<HirExpr>,
        ItemTree,
        ItemHeader,
        ItemKey,
        LocalDeclFingerprint,
        DeclBinder,
        ImportSpec,
        InterfaceInputs,
        HirModule,
        BodyHir,
        SourceMap,
        Pool<'_, HirExpr>,
        Lowered,
        Spelling,
        Block,
        HirItem,
        HirExpr,
        HirNode,
        HirStmt,
        HirPattern,
        HirType,
        HirArg,
        HirAttr,
        HirParam,
        HirSkin,
        GenericPath,
        Candidate,
        RuleArm,
        Attachment,
        VisualPart,
        Forward,
        Slot,
        CapRef,
        FrozenSite,
        FrozenSyntaxDigest,
        OwnerId,
        OwnerQualified<HirExpr>,
        RenderedHost,
        HostBranch,
        SlotSurfaceContract,
        WireRole,
        WireRoleSpec,
        SubRoleId,
        ControllerTypeId,
        wire_table::ControllerSpec
    );
    assert_eq!(size_of::<Option<ExprId>>(), 4);
    assert!(size_of::<BodyHir>() <= 40);
    assert!(size_of::<HirStmt>() <= 8);
}
#[test]
fn slot_host_alternatives_preserve_lexical_provenance() {
    let module = Arc::new(component("row { if active { slot } }"));
    let app_snap = ModuleSnapshot::new(APP, module.clone());
    let lib_snap = ModuleSnapshot::new(LIB, module.clone());
    let b = body(&module);
    let key = module.items.items().iter().next().unwrap().1.key;
    let owner = OwnerId::new(APP, key);
    let rendered = OwnerId::new(LIB, key);
    let slot = owner
        .qualify(&app_snap, b.slots().iter().next().unwrap().0)
        .unwrap();
    let lexical = SlotSurfaceContract::new(slot, owner, owner);
    assert_eq!(lexical.rendered, SlotHostProjection::Unknown);
    let host = RenderedHost::new(
        rendered
            .qualify(&lib_snap, b.nodes().iter().next().unwrap().0)
            .unwrap(),
        true,
        false,
    );
    let uniform = lexical.clone().with_host(SlotHostProjection::Uniform(host));
    assert_ne!(uniform.rendered, lexical.rendered);
    let guard = owner
        .qualify(&app_snap, b.exprs().iter().next().unwrap().0)
        .unwrap();
    let input = rendered
        .qualify(&lib_snap, b.exprs().iter().next().unwrap().0)
        .unwrap();
    use BranchCondition::*;
    let multi = uniform.with_host(SlotHostProjection::MultiBranch(Arc::from([
        HostBranch::new(
            [
                WhenTrue(guard),
                MatchArm {
                    input,
                    arm_index: 0,
                },
            ],
            host,
        ),
        HostBranch::new(
            [
                WhenTrue(guard),
                MatchArm {
                    input,
                    arm_index: 1,
                },
            ],
            host,
        ),
        HostBranch::new(
            [WhenFalse(guard)],
            RenderedHost::new(host.node, false, true),
        ),
        HostBranch::new([Unconditional], host),
    ])));
    let branches = multi.rendered.branches().unwrap();
    assert_eq!(
        *branches[0].conditions,
        [
            WhenTrue(guard),
            MatchArm {
                input,
                arm_index: 0
            }
        ]
    );
    assert_ne!(branches[0], branches[1]);
    assert_eq!(*branches[2].conditions, [WhenFalse(guard)]);
    assert_eq!(*branches[3].conditions, [Unconditional]);
    assert_eq!(multi.slot, slot);
    assert_eq!((multi.lexical_theme, multi.taint_origin), (owner, owner));
    assert_ne!(host.node.owner, slot.owner);
}
#[test]
fn spans_cover_wide_offsets_and_typed_operands() {
    let source = format!(
        r#"@fret(1)
export component Large() {{ text("{}")
 Panel(value: $palette.ink, active: !a && b, size: 2dp, values: [1, ...more]) }}"#,
        "x".repeat(70000)
    );
    let m = checked(&source);
    let b = body(&m);
    let id = m.items.items().iter().next().unwrap().0;
    let slice = |r: fret_syntax::TextRange| &source[r.start as usize..r.end as usize];
    let mut query = false;
    let mut literal = false;
    let mut boolean = false;
    for (expr, e) in b.exprs().iter() {
        let span = m.source_map.range(id, expr).unwrap();
        match e {
            HirExpr::TokenRef(_, _) => {
                assert_eq!(slice(span), "$palette.ink");
                query = true
            }
            HirExpr::Literal(Literal::Str(_)) => {
                assert_eq!(slice(span).len(), 70002);
                literal = true
            }
            HirExpr::Binary {
                op: BinaryOp::And,
                lhs,
                ..
            } => {
                assert!(matches!(
                    b.exprs().get(*lhs),
                    Some(HirExpr::Unary {
                        op: UnaryOp::Not,
                        ..
                    })
                ));
                boolean = true
            }
            _ => (),
        }
    }
    assert!(literal && query && boolean);
    let ops = m
        .source_map
        .anchors(id, Anchor::Operator)
        .map(slice)
        .collect::<Vec<_>>();
    assert!(ops.contains(&"!"));
    assert!(ops.contains(&"&&"));
    let bad = parse("@fret(1)\n???");
    assert!(!bad.is_ok());
    let recovered = lower(bad.cursor()).unwrap();
    recovered.validate().unwrap();
    assert_eq!(body(&recovered).root().kind, ItemKind::Error);
    assert!(body(&recovered).stmts().contains(&HirStmt::Error));
    assert!(lower(parse("@fret(99)").cursor()).is_err());
}
#[test]
fn default_hashes_preserve_rom_and_decoded_api_rules() {
    let literal = checked(
        r#"@fret(1)
export component Label(value: String = "word") { frame }"#,
    );
    let raw = checked(
        r##"@fret(1)
export component Label(value: String = r#"word"#) { frame }"##,
    );
    let default = |m: &Lowered| {
        body(m)
            .exact()
            .iter()
            .find_map(|x| {
                if let ExactDigest::PublicDefault(_, v) = x {
                    Some(*v)
                } else {
                    None
                }
            })
            .unwrap()
    };
    assert_eq!(default(&literal), default(&raw));
    assert_ne!(
        body(&literal).digests()[0].digest,
        body(&raw).digests()[0].digest
    );
    let mut bytes = b"(LiteralExpr:tString:".to_vec();
    bytes.extend(4u64.to_le_bytes());
    bytes.extend(b"word)");
    assert_eq!(default(&literal), fret_compiler::blake3_hash(&bytes));
}
#[test]
fn incremental_headers_and_spans_match_cold_after_insertion_and_rebinding() {
    let text = "@fret(1)\nfn helper(x: Int) -> Int = x + 1\nexport component Panel(value: Int = 2) { text(\"hello\") }";
    let mut db = QueryDb::new(64);
    for source in [
        text.to_owned(),
        text.replace("fn helper", "const pad: Int = 0\nfn helper"),
        text.replace("= 2", "= helper(2)"),
        text.replace("= 2", "= helper(2)").replace("+ 1", "+ 3"),
        text.to_owned(),
    ] {
        db.set_source(LIB, source.clone().into());
        let cold = checked(&source);
        assert_eq!(db.item_tree(LIB).unwrap(), cold.items);
        assert_eq!(db.lower_hir(LIB).unwrap(), cold.hir);
        assert_eq!(db.source_map(LIB).unwrap(), cold.source_map);
        let mut other = QueryDb::new(8);
        other.set_source(LIB, source.into());
        assert_eq!(db.module_summary(LIB), other.module_summary(LIB));
    }
}

fn module_hash(source: &str) -> fret_compiler::query::InterfaceHash {
    let mut db = QueryDb::default();
    db.set_source(LIB, format!("@fret(1)\n{source}").into());
    db.interface_hash(LIB).unwrap()
}

#[test]
fn evaluated_imports_follow_implementations_across_aliases_and_reexports() {
    let leaf = FileId::new(3);
    let bridge = FileId::new(4);
    let helper = "@fret(1)\nfn inc(x: Int) -> Int = x + 1\nexport fn adjust(x: Int) -> Int = inc(x)\nexport fn idle(x: Int) -> Int = x + 8";
    for (selection, call, forward) in [
        ("adjust", "adjust", None),
        ("adjust as offset", "offset", None),
        (
            "tweak as offset",
            "offset",
            Some(r#"export { adjust as tweak } from "a""#),
        ),
        (
            "tweak",
            "tweak",
            Some(
                r#"import { adjust } from "a"
export fn tweak(x: Int) -> Int = adjust(x)"#,
            ),
        ),
    ] {
        let mut db = QueryDb::new(128);
        db.set_source(leaf, helper.into());
        let target = if let Some(src) = forward {
            db.set_source(bridge, format!("@fret(1)\n{src}").into());
            db.set_manifest(bridge, [("a".into(), leaf)].into());
            bridge
        } else {
            leaf
        };
        db.set_manifest(LIB, [("helper".into(), target)].into());
        db.set_source(
            LIB,
            format!(
                r#"@fret(1)
import {{ {selection} }} from "helper"
export fn shifted(x: Int, y: Int = {call}(x)) -> Int = y"#
            )
            .into(),
        );
        db.set_source(
            APP,
            r#"@fret(1)
import { shifted } from "lib"
export fn main(x: Int, y: Int = shifted(x)) -> Int = y"#
                .into(),
        );
        db.set_manifest(APP, [("lib".into(), LIB)].into());
        let a = db.interface_hash(leaf).unwrap();
        let b = db.interface_hash(LIB).unwrap();
        let c = db.module_summary(APP).unwrap();
        db.set_source(leaf, helper.replace("+ 8", "+ 9").into());
        assert!(Arc::ptr_eq(&c, &db.module_summary(APP).unwrap()));
        db.set_source(leaf, helper.replace("+ 1", "+ 2").into());
        assert_eq!(a, db.interface_hash(leaf).unwrap());
        assert_ne!(b, db.interface_hash(LIB).unwrap(), "{selection}");
        assert_ne!(c.interface, db.module_summary(APP).unwrap().interface);
        db.set_source(leaf, helper.replace("= inc(x)", "= x + 3").into());
        assert_ne!(b, db.interface_hash(LIB).unwrap());
        db.set_source(
            LIB,
            format!(
                r#"@fret(1)
import {{ {selection} }} from "helper"
export component Panel() {{ frame }}"#
            )
            .into(),
        );
        let unused = db.module_summary(LIB).unwrap();
        db.set_source(leaf, helper.into());
        assert!(Arc::ptr_eq(&unused, &db.module_summary(LIB).unwrap()));
    }
}

#[test]
fn package_only_names_cannot_be_forwarded_as_public() {
    let origin = FileId::new(3);
    let mut db = QueryDb::default();
    let src = "@fret(1)\nexport(package) enum Internal { Quiet }\nexport enum Public { Green }";
    db.set_source(origin, src.into());
    db.set_manifest(LIB, [("a".into(), origin)].into());
    db.set_manifest(
        APP,
        Manifest::new(PackageId::new(10), [("b".into(), LIB)].into()),
    );
    db.set_source(
        APP,
        r#"@fret(1)
import "b"
export struct Options { value: Public }"#
            .into(),
    );
    for suffix in ["", " as api"] {
        db.set_source(
            LIB,
            format!(
                r#"@fret(1)
export import "a"{suffix}"#
            )
            .into(),
        );
        db.set_source(origin, src.into());
        let before = db.interface_hash(LIB).unwrap();
        let foreign = db.module_summary(APP).unwrap();
        let local = db.module_summary(LIB).unwrap().package_surface;
        db.set_source(origin, src.replace("Quiet", "Loud").into());
        assert_eq!(before, db.interface_hash(LIB).unwrap());
        assert_eq!(
            local == db.module_summary(LIB).unwrap().package_surface,
            suffix.is_empty()
        );
        assert!(Arc::ptr_eq(&foreign, &db.module_summary(APP).unwrap()));
        db.set_source(
            origin,
            src.replace("export enum Public", "export(package) enum Public")
                .into(),
        );
        assert_ne!(before, db.interface_hash(LIB).unwrap());
        assert_ne!(foreign, db.module_summary(APP).unwrap());
    }
    db.set_source(
        LIB,
        r#"@fret(1)
export { Internal as Visible } from "a""#
            .into(),
    );
    assert_eq!(
        db.module_summary(APP),
        Err(QueryError::Visibility {
            file: origin,
            name: "Internal".into()
        })
    );
}

#[test]
fn nominal_origins_and_package_only_edits_cross_forwarders() {
    let a = FileId::new(3);
    let b = FileId::new(4);
    let facade = FileId::new(5);
    for (first, second, ty) in [
        (
            r#"export { Tone as Shade } from "a""#,
            r#"export { Shade as Color } from "b""#,
            "Color",
        ),
        (
            r#"export import "a" as model"#,
            r#"export import "b" as api"#,
            "api::model::Tone",
        ),
    ] {
        let mut db = QueryDb::default();
        for f in [a, b] {
            db.set_source(f, "@fret(1)\nexport enum Tone { Quiet }".into());
        }
        db.set_source(LIB, format!("@fret(1)\n{first}").into());
        db.set_source(facade, format!("@fret(1)\n{second}").into());
        db.set_source(
            APP,
            format!(
                r#"@fret(1)
import "api"
export struct Options {{ tone: {ty} }}"#
            )
            .into(),
        );
        db.set_manifest(LIB, [("a".into(), a)].into());
        db.set_manifest(facade, [("b".into(), LIB)].into());
        db.set_manifest(APP, [("api".into(), facade)].into());
        let local = db.interface_hash(APP).unwrap();
        db.set_manifest(a, Manifest::new(PackageId::new(2), Default::default()));
        assert_ne!(local, db.interface_hash(APP).unwrap());
        db.set_manifest(LIB, [("a".into(), b)].into());
        assert_ne!(local, db.interface_hash(APP).unwrap());
        let prior = db.module_summary(APP).unwrap();
        db.set_manifest(
            APP,
            Manifest::new(PackageId::new(3), [("api".into(), facade)].into()),
        );
        assert_ne!(prior.imports, db.module_summary(APP).unwrap().imports);
    }
}

#[test]
fn flow_root_inputs_include_transparent_branches_and_private_children() {
    for (a, b) in [
        ("frame", "frame(display: .contents) { frame; frame }"),
        (
            "frame(display: .contents) { row }",
            "frame(display: .contents) { row; row }",
        ),
        (
            "if active { frame } else { row }",
            "if active { frame } else { row; frame }",
        ),
        (
            "for x in xs key x { row }",
            "for x in xs key x { row; frame }",
        ),
        ("frame", "frame @portal(to: &host)"),
        ("slot { row }", "slot { row; frame }"),
    ] {
        let project = |body: &str| module_hash(&format!("export component Cell() {{ {body} }}"));
        assert_ne!(project(a), project(b), "{a} => {b}");
    }
    let src = "component Child() { frame }\nexport component Parent() { Child() }";
    assert_ne!(
        module_hash(src),
        module_hash(&src.replace("frame", "frame; frame"))
    );
}

#[test]
fn lexical_payloads_follow_only_visible_definitions() {
    for (decl, from, to) in [
        ("let x = 1", "1", "true"),
        ("state x: Int = 1", "Int", "Bool"),
        ("computed x: Int = 1", "Int", "Bool"),
        ("consume density as x: Int = 1", "Int", "Bool"),
        ("let seed = 1; let other = seed; let x = other", "1", "true"),
    ] {
        for payload in [
            "row { slot item(value: x) }",
            "Child { fill item => slot item(value: x) }",
        ] {
            let src = format!("export component Panel() {{ {decl}; {payload} }}");
            assert_ne!(
                module_hash(&src),
                module_hash(&src.replace(from, to)),
                "{src}"
            );
        }
    }
    let src = "export component Panel() { let x = 1; row { let x = false; slot item(value: x) } }";
    assert_eq!(module_hash(src), module_hash(&src.replace('1', "2")));
    assert_ne!(module_hash(src), module_hash(&src.replace("false", "true")));
}

#[test]
fn default_scope_and_qualified_generic_paths() {
    for item in [
        "fn read(value: Int = value) -> Int = value",
        "component Panel(value: Int = value) { row }",
        "skin Shade(value: Int = value) { opacity: 1 }",
    ] {
        let src = format!("const value: Int = 1\nexport {item}");
        assert_ne!(
            module_hash(&src),
            module_hash(&src.replace("= 1", "= 2")),
            "{item}"
        );
    }
    let later = "const value: Int = 1\nexport fn read(value: Int, next: Int = value) -> Int = next";
    assert_eq!(module_hash(later), module_hash(&later.replace('1', "2")));
    for (name, equal) in [("T", true), ("ns::T", false)] {
        let src = format!("export struct Box<T> {{ value: {name} }}");
        assert_eq!(
            module_hash(&src) == module_hash(&src.replace('T', "U")),
            equal
        );
    }
}

#[test]
fn unreachable_helper_reads_are_absent_from_item_tree() {
    let src = LIB_SRC.replace("x + 1", "x + left");
    let mut db = session(128, &src);
    let summary = db.module_summary(APP).unwrap();
    let tree = db.item_tree(LIB).unwrap();
    db.reset_stats();
    db.set_source(LIB, src.replace("left", "right").into());
    assert!(Arc::ptr_eq(&summary, &db.module_summary(APP).unwrap()));
    assert!(Arc::ptr_eq(&tree, &db.item_tree(LIB).unwrap()));
    assert_eq!(db.stats(Q::Imports).recomputes, 0);
}

#[test]
fn generation_retention_is_bounded_across_large_declaration_edits() {
    const MIB: usize = 1024 * 1024;
    for rotating in [false, true] {
        let mut db = QueryDb::new(64);
        let source = |revision: usize, large: bool| {
            use std::fmt::Write;
            let mut text = String::from("@fret(1)");
            if large {
                write!(
                    text,
                    r#"
const large: String = "{}{revision}""#,
                    "x".repeat(MIB)
                )
                .unwrap();
            }
            for i in 0..199 {
                let version = if rotating {
                    if i < revision { i + 1 } else { 0 }
                } else if i == 0 {
                    revision
                } else {
                    0
                };
                write!(
                    text,
                    r#"
component Widget{i}() {{ text("{version}") }}"#
                )
                .unwrap();
            }
            Arc::<str>::from(text)
        };
        let mut max_slabs = 0;
        let mut max_bytes = 0;
        let info = allocation_counter::measure(|| {
            for revision in 0..=50 {
                db.set_source(LIB, source(revision, true));
                let snapshot = db.lower_hir(LIB).unwrap();
                assert_eq!(snapshot.bodies().len(), 200);
                let (slabs, bytes) = snapshot.storage_usage();
                max_slabs = max_slabs.max(slabs);
                max_bytes = max_bytes.max(bytes);
                assert!(
                    slabs <= 5 && bytes < MIB + 256 * 1024,
                    "{revision} {slabs} {bytes}"
                );
            }
        });
        assert!(info.bytes_current < 6 * MIB as i64, "{info:?}");
        let deletion = allocation_counter::measure(|| {
            db.set_source(LIB, source(50, false));
            db.lower_hir(LIB).unwrap();
        });
        let after_delete = info.bytes_current + deletion.bytes_current;
        assert!((0..MIB as i64).contains(&after_delete));
        let after = db.lower_hir(LIB).unwrap();
        let (slabs, bytes) = after.storage_usage();
        assert_eq!(after.bodies().len(), 199);
        assert!(slabs <= 4 && bytes < 256 * 1024);
        println!(
            "session rotating={rotating} edits=50 max_slabs={max_slabs} max_storage={max_bytes} session_live={} deleted_slabs={slabs} deleted_storage={bytes} deleted_session={after_delete}",
            info.bytes_current
        );
    }
}

#[test]
fn repeated_operations_arguments_and_binders_relocate_by_occurrence() {
    let src = r#"@fret(1)
component Panel(x: Int) {
 row { on press => { emit save(value: x); emit save(value: x) }
 slot item(value: x, value: x) }
}"#;
    let mut db = QueryDb::default();
    for input in [
        src.to_owned(),
        src.replace("component Panel", "// offset\ncomponent Panel"),
    ] {
        let cold = checked(&input);
        db.set_source(LIB, input.clone().into());
        let map = db.source_map(LIB).unwrap();
        assert_eq!(map, cold.source_map);
        let b = body(&cold);
        let id = cold.items.items().iter().next().unwrap().0;
        let slice = |r: fret_syntax::TextRange| &input[r.start as usize..r.end as usize];
        let emissions = map
            .statements(id, b)
            .filter(|(idx, _)| matches!(b.stmts()[*idx], HirStmt::Control(Control::Emit, _)))
            .map(|(_, r)| r)
            .collect::<Vec<_>>();
        assert_eq!(emissions.len(), 2);
        assert!(emissions[0].end < emissions[1].start);
        for r in emissions {
            assert_eq!(slice(r).trim_end_matches(';'), "emit save(value: x)");
        }
        let args = (0..b.args().len())
            .map(|i| map.argument(id, i).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(args.len(), 2);
        assert_ne!(args[0], args[1]);
        for r in args {
            assert_eq!(slice(r), "value: x");
        }
        assert_eq!(
            map.statements(id, b)
                .filter(|(idx, r)| matches!(
                    b.stmts()[*idx],
                    HirStmt::Control(Control::Payload(false), _)
                ) && slice(*r) == "value: x")
                .count(),
            2
        );
        assert!(map.anchors(id, Anchor::Binder).any(|r| slice(r) == "x"));
    }
}

#[test]
fn stale_qualified_handles_fail_but_unedited_bodies_remain_valid() {
    let source = r#"@fret(1)
component Foo() { text("one") }
component Bar() { text("two") }"#;
    let mut db = QueryDb::default();
    db.set_source(LIB, source.into());
    let tree = db.item_tree(LIB).unwrap();
    let before = db.lower_hir(LIB).unwrap();
    let before_snap = db.module_snapshot(LIB).unwrap();
    db.set_source(LIB, source.replace(r#""one""#, r#""new""#).into());
    let after = db.lower_hir(LIB).unwrap();
    let after_snap = db.module_snapshot(LIB).unwrap();
    for (id, header) in tree.items().iter() {
        let old = before.shared(id).unwrap();
        let new = after.shared(id).unwrap();
        let saved = before_snap
            .qualify(header.key, old.exprs().iter().next().unwrap().0)
            .unwrap();
        assert!(saved.resolve(&before_snap).is_some());
        assert_eq!(old.exprs().len(), new.exprs().len());
        let unchanged = tree.name(id) == Some("Bar");
        assert_eq!(Arc::ptr_eq(old, new), unchanged);
        assert_eq!(saved.resolve(&after_snap).is_some(), unchanged);
        assert_eq!(after_snap.range(saved).is_some(), unchanged);
    }
}

#[test]
fn mod_override_keys_follow_full_paths_after_reordering() {
    let mut db = QueryDb::default();
    let mut prior = Vec::new();
    for targets in [
        &["a::Main", "a::Other"][..],
        &["b::Main", "a::Other", "a::Main", "a::Main"],
    ] {
        let mut source = String::from("@fret(1)\n");
        for target in targets {
            source.push_str(&format!(
                "@mod override {target} {{ part card {{ opacity: 1 }} }}\n"
            ));
        }
        db.set_source(LIB, source.into());
        let tree = db.item_tree(LIB).unwrap();
        let hir = db.lower_hir(LIB).unwrap();
        for ((id, h), &name) in tree.items().iter().zip(targets) {
            let current = hir.shared(id).unwrap();
            if let Some((_, key, first)) = prior.iter().find(|(n, _, _)| *n == name) {
                if h.key.disambiguator == 0 {
                    assert_eq!(h.key, *key);
                    assert!(Arc::ptr_eq(current, first));
                } else {
                    assert_eq!(h.key.disambiguator, 1);
                    assert_eq!(h.key.canonical_name, key.canonical_name);
                }
            } else {
                assert_eq!(h.key.disambiguator, 0);
                prior.push((name, h.key, current.clone()));
            }
        }
    }
    assert_ne!(prior[0].1.canonical_name, prior[1].1.canonical_name);
}

#[test]
fn const_evaluation_crosses_imports_without_changing_ordinary_signatures() {
    let mut db = QueryDb::default();
    let a = FileId::new(3);
    let src = "@fret(1)\nexport fn adjust(x: Int) -> Int = x + 1";
    db.set_source(a, src.into());
    db.set_source(
        LIB,
        r#"@fret(1)
import { adjust } from "a"
export const offset: Int = adjust(2)"#
            .into(),
    );
    db.set_source(
        APP,
        r#"@fret(1)
import { offset } from "b"
export component Panel(x: Int = offset) { row }"#
            .into(),
    );
    db.set_manifest(LIB, [("a".into(), a)].into());
    db.set_manifest(APP, [("b".into(), LIB)].into());
    let before = db.interface_hash(APP).unwrap();
    let ordinary = db.interface_hash(LIB).unwrap();
    db.set_source(a, src.replace("+ 1", "+ 2").into());
    assert_ne!(before, db.interface_hash(APP).unwrap());
    assert_eq!(ordinary, db.interface_hash(LIB).unwrap());
}

#[test]
fn later_let_and_pattern_bindings_do_not_capture_outer_defaults() {
    let src =
        "const seed: Int = 1\nexport component Panel() { let seed = seed; slot item(value: seed) }";
    assert_ne!(module_hash(src), module_hash(&src.replace('1', "2")));
    let src = "const seed: Int = 1\nexport component Panel() { match mode { .Some(seed) => { slot item(value: seed) } _ => { row } } }";
    assert_eq!(module_hash(src), module_hash(&src.replace('1', "2")));
    let src = src.replace("_ => { row }", "_ => { slot other(value: seed) }");
    assert_ne!(module_hash(&src), module_hash(&src.replace('1', "2")));
}

#[test]
fn shared_value_closure_remains_linear_in_a_layered_dag() {
    let mut src = String::from("const seed: Int = 1\n");
    let mut name = String::from("seed");
    for depth in 0..64 {
        let next = format!("v{depth}");
        src.push_str(&format!("const {next}: Int = {name} + {name}\n"));
        name = next;
    }
    for export in 0..64 {
        src.push_str(&format!(
            "export fn read{export}(x: Int = {name}) -> Int = x\n"
        ));
    }
    let m = checked(&format!("@fret(1)\n{src}"));
    for (_, h) in m.items.items().iter().take(65).skip(1) {
        assert_eq!(
            m.items
                .references(h.inputs.value_references)
                .filter(|(_, v)| *v == ReferenceKind::Evaluation)
                .count(),
            1
        );
    }
    assert_ne!(
        module_hash(&src),
        module_hash(&src.replace("= 1\n", "= 2\n"))
    );
}

#[test]
fn declaration_binder_spans_preserve_selected_aliases_and_tuple_order() {
    let src = r#"@fret(1)
import { Tone as T, Options } from "ui"
export tokens AppTokens as app { gap: Length = 2dp }
let (left, right) = (1, 2)"#;
    let module = checked(src);
    for (id, _) in module.items.items().iter() {
        let binders = module.items.binders(id).unwrap();
        assert_eq!(binders.len(), 2);
        for (i, binder) in binders.iter().enumerate() {
            let span = module.source_map.binder(id, i).unwrap();
            assert_eq!(
                &src[span.start as usize..span.end as usize],
                module.items.text(binder.name).unwrap()
            );
        }
        assert!(module.source_map.binder(id, binders.len()).is_none());
    }
}

#[test]
fn long_block_overflow_and_spelling_offsets_survive_generation_compaction() {
    let mut db = QueryDb::new(128);
    let repeated = "text(\"same\");".repeat(300);
    for i in 0..6 {
        let src = format!(
            "@fret(1)\ncomponent Big() {{ row {{ {repeated} }} }}\ncomponent Other() {{ text(\"{i}\") }}"
        );
        db.set_source(LIB, src.clone().into());
        let fresh = checked(&src);
        assert_eq!(fresh.hir, db.lower_hir(LIB).unwrap());
        assert_eq!(fresh.source_map, db.source_map(LIB).unwrap());
        assert!(!body(&fresh).long_blocks().is_empty());
    }
}

#[test]
fn recursive_contracts_do_not_observe_unrelated_implementations() {
    let src = r#"struct Head { tail: Tail? }
struct Tail { head: Head?, value: Int }
export struct Public { root: Head }
export fn idle(x: Int) -> Int = x + 1"#;
    let before = module_hash(src);
    assert_eq!(before, module_hash(&src.replace("+ 1", "+ 2")));
    assert_ne!(
        before,
        module_hash(&src.replace("value: Int", "value: Bool"))
    );
}

#[test]
fn private_body_restores_evaluation_edges_on_new_reachability() {
    let mut db = QueryDb::default();
    let src = r#"@fret(1)
const seed: Int = 1
fn plus(x: Int) -> Int = x + seed
export component Panel(x: Int = 0) { row }"#;
    db.set_source(LIB, src.into());
    let before = db.lower_hir(LIB).unwrap();
    let helper = db.item_tree(LIB).unwrap().items().iter().nth(1).unwrap().0;
    let active = src.replace("= 0)", "= plus(0))");
    db.set_source(LIB, active.clone().into());
    let x = db.interface_hash(LIB).unwrap();
    assert!(Arc::ptr_eq(
        before.shared(helper).unwrap(),
        db.lower_hir(LIB).unwrap().shared(helper).unwrap()
    ));
    assert_eq!(db.item_tree(LIB).unwrap(), checked(&active).items);
    db.set_source(LIB, active.replace("= 1", "= 2").into());
    assert_ne!(x, db.interface_hash(LIB).unwrap());
}

#[test]
fn root_component_fills_delegated_fallbacks_and_portal_host() {
    // Counterexample 1: root component-call children, named fills, and empty fill overrides.
    for (a, b) in [
        (
            "component Pass() { slot }\nexport component Parent() { Pass { frame } }",
            "component Pass() { slot }\nexport component Parent() { Pass { frame; frame } }",
        ),
        (
            "component Pass() { slot inner }\nexport component Parent() { Pass { fill inner { row } } }",
            "component Pass() { slot inner }\nexport component Parent() { Pass { fill inner { row; frame } } }",
        ),
        (
            "component Pass() { slot { frame; frame } }\nexport component Parent() { Pass }",
            "component Pass() { slot { frame; frame } }\nexport component Parent() { Pass {} }",
        ),
        (
            "component Pass() { slot inner { frame; frame } }\nexport component Parent() { Pass }",
            "component Pass() { slot inner { frame; frame } }\nexport component Parent() { Pass { fill inner {} } }",
        ),
        // Counterexample 2: delegated root-slot fallback cardinality & non-transparent ancestors.
        (
            "export component Pass() { slot }\nexport component Outer() { Pass { fill => slot { frame } } }",
            "export component Pass() { slot }\nexport component Outer() { Pass { fill => slot { frame; frame } } }",
        ),
        (
            "export component Pass() { slot }\nexport component Outer() { row { Pass { fill => slot { frame } } } }",
            "export component Pass() { slot }\nexport component Outer() { row { Pass { fill => slot { frame; frame } } } }",
        ),
        (
            "component Child() { frame }\nexport component Pass() { slot }\nexport component Outer() { row { Pass { fill => slot { Child() } } } }",
            "component Child() { frame; frame }\nexport component Pass() { slot }\nexport component Outer() { row { Pass { fill => slot { Child() } } } }",
        ),
        (
            "component Child() { frame }\nexport component Outer() { row { slot { Child() } } }",
            "component Child() { frame; frame }\nexport component Outer() { row { slot { Child() } } }",
        ),
        // Counterexample 3: adding/removing @portal_host on a root-flow node.
        (
            "export component Host() { frame }",
            "export component Host() { frame @portal_host(space: .local, clip: .panel, modal: .local) }",
        ),
    ] {
        assert_ne!(module_hash(a), module_hash(b), "{a} => {b}");
    }
    // Internal non-root props and non-root @portal_host still early-cut-off.
    let prop_edit = "component Pass(title: String = \"default\") { slot }\nexport component Parent() { Pass(title: \"a\") { text(\"hello\") } }";
    assert_eq!(
        module_hash(prop_edit),
        module_hash(
            &prop_edit
                .replace("title: \"a\"", "title: \"b\"")
                .replace("\"hello\"", "\"world\"")
        )
    );
    let inner_host = "export component Outer() { row { frame } }";
    assert_eq!(
        module_hash(inner_host),
        module_hash(
            "export component Outer() { row { frame @portal_host(space: .local, clip: .panel, modal: .local) } }"
        )
    );
}

#[test]
fn slot_and_delegation_payloads_close_across_control_flow_and_generic_actuals() {
    for (src, from, to) in [
        (
            "export component Panel(xs: List<Int>, ys: List<String>) { col { for x in xs key x { slot item(value: x) } } }",
            "in xs",
            "in ys",
        ),
        (
            "export component Panel() { let items = [1]; col { for x in items key x { slot item(value: x) } } }",
            "[1]",
            "[\"hello\"]",
        ),
        (
            "export component Panel(a: Opt<Int>, b: Opt<String>) { match a { .Some(v) => { slot item(value: v) } _ => { row } } }",
            "match a",
            "match b",
        ),
        (
            "export component Panel() { let mode = .Some(1); match mode { .Some(v) => { slot item(value: v) } _ => { row } } }",
            ".Some(1)",
            ".Some(\"hello\")",
        ),
        (
            "export component Panel(a: Opt<Int>, b: Opt<String>) { if let .Some(v) = a { slot item(value: v) } }",
            "= a",
            "= b",
        ),
        (
            "export component Panel() { let mode = .Some(1); if let .Some(v) = mode { slot item(value: v) } }",
            ".Some(1)",
            ".Some(\"hello\")",
        ),
        (
            "export component Parent() { GenericList(items: [1]) { fill item(v) => slot item(value: v) } }",
            "[1]",
            "[\"hello\"]",
        ),
        (
            "export component Parent() { GenericList(items: [1]) { fill item => slot item } }",
            "[1]",
            "[\"hello\"]",
        ),
        (
            "export component Parent() { GenericList(items: [1]) { fill item(v) { slot outer(value: v) } } }",
            "[1]",
            "[\"hello\"]",
        ),
    ] {
        assert_ne!(
            module_hash(src),
            module_hash(&src.replace(from, to)),
            "{src}"
        );
    }
    // Imported const feeding for-loop slot payload invalidates across files.
    let mut db = QueryDb::default();
    let data = FileId::new(3);
    db.set_source(data, "@fret(1)\nexport const items: List<Int> = [1]".into());
    db.set_source(
        LIB,
        "@fret(1)\nimport { items } from \"data\"\nexport component Panel() { col { for x in items key x { slot item(value: x) } } }"
            .into(),
    );
    db.set_manifest(LIB, [("data".into(), data)].into());
    let before = db.interface_hash(LIB).unwrap();
    db.set_source(
        data,
        "@fret(1)\nexport const items: List<String> = [\"hello\"]".into(),
    );
    assert_ne!(before, db.interface_hash(LIB).unwrap());

    // Unused let/for/match/if-let/GenericList actuals still early-cut-off.
    for (src, from, to) in [
        (
            "export component Panel(xs: List<Int>, ys: List<String>) { let unused = 1; col { for x in xs key x { text(\"hi\") } } }",
            "let unused = 1",
            "let unused = 2",
        ),
        (
            "export component Panel(xs: List<Int>, ys: List<String>) { col { for x in xs key x { text(\"hi\") } } }",
            "in xs",
            "in ys",
        ),
        (
            "export component Parent() { GenericList(items: [1]) { fill item(v) { text(\"hi\") } } }",
            "[1]",
            "[\"hello\"]",
        ),
    ] {
        assert_eq!(
            module_hash(src),
            module_hash(&src.replace(from, to)),
            "{src}"
        );
    }
}

#[test]
fn local_param_does_not_shadow_function_call_evaluation_edge() {
    // Local helper function shadowed by same-named parameter.
    let local_src = "fn adjust(x: Int) -> Int = x + 1\nexport fn read(adjust: Int, value: Int = adjust(2)) -> Int = value";
    assert_ne!(
        module_hash(local_src),
        module_hash(&local_src.replace("+ 1", "+ 2"))
    );

    // Imported function and namespace call shadowed by same-named parameters.
    let dep = FileId::new(3);
    let dep_src = "@fret(1)\nexport fn adjust(x: Int) -> Int = x + 1";
    for consumer in [
        "@fret(1)\nimport { adjust } from \"a\"\nexport fn read(adjust: Int, value: Int = adjust(2)) -> Int = value",
        "@fret(1)\nimport \"a\" as api\nexport fn read(api: Int, value: Int = api::adjust(2)) -> Int = value",
    ] {
        let mut db = QueryDb::default();
        db.set_source(dep, dep_src.into());
        db.set_source(LIB, consumer.into());
        db.set_manifest(LIB, [("a".into(), dep)].into());
        let before = db.interface_hash(LIB).unwrap();
        db.set_source(dep, dep_src.replace("+ 1", "+ 2").into());
        assert_ne!(before, db.interface_hash(LIB).unwrap(), "{consumer}");
    }
}

#[test]
fn if_let_scrutinee_resolves_before_pattern_binders() {
    let const_src = "const seed: Opt<Int> = .Some(1)\nexport component Panel() { if let .Some(seed) = seed { slot item(value: seed) } }";
    assert_ne!(
        module_hash(const_src),
        module_hash(&const_src.replace(".Some(1)", ".Some(2)"))
    );
    let let_src = "export component Panel() { let seed = .Some(1); if let .Some(seed) = seed { slot item(value: seed) } }";
    assert_ne!(
        module_hash(let_src),
        module_hash(&let_src.replace(".Some(1)", ".Some(2)"))
    );
    let else_src = "const seed: Int = 1\nexport component Panel(m: Opt<Int>) { if let .Some(seed) = m { row } else { slot other(value: seed) } }";
    assert_ne!(
        module_hash(else_src),
        module_hash(&else_src.replace("= 1", "= 2"))
    );
}

#[test]
fn explicit_reexport_rejects_private_missing_and_downgraded_targets() {
    let origin = FileId::new(3);
    let mut db = QueryDb::default();
    db.set_source(
        origin,
        "@fret(1)\nenum Hidden { Quiet }\nexport enum Public { Green }".into(),
    );
    db.set_manifest(LIB, [("a".into(), origin)].into());
    for (reexport, expected_name) in [
        ("export { Hidden as Visible } from \"a\"", "Hidden"),
        ("export { Missing as Visible } from \"a\"", "Missing"),
        ("export(package) { Hidden as Visible } from \"a\"", "Hidden"),
    ] {
        db.set_source(LIB, format!("@fret(1)\n{reexport}").into());
        assert_eq!(
            db.interface_hash(LIB),
            Err(QueryError::Visibility {
                file: origin,
                name: expected_name.into(),
            }),
            "{reexport}"
        );
    }
    // Public -> Private downgrade invalidates with Visibility error and recovers on restore.
    db.set_source(
        LIB,
        "@fret(1)\nexport { Public as Visible } from \"a\"".into(),
    );
    let ok = db.interface_hash(LIB).unwrap();
    db.set_source(
        origin,
        "@fret(1)\nenum Hidden { Quiet }\nenum Public { Green }".into(),
    );
    assert_eq!(
        db.interface_hash(LIB),
        Err(QueryError::Visibility {
            file: origin,
            name: "Public".into(),
        })
    );
    db.set_source(
        origin,
        "@fret(1)\nenum Hidden { Quiet }\nexport enum Public { Green }".into(),
    );
    assert_eq!(db.interface_hash(LIB), Ok(ok));
    // Bare `export import "a"` preserves filtering semantics without error.
    db.set_source(LIB, "@fret(1)\nexport import \"a\"".into());
    assert!(db.interface_hash(LIB).is_ok());
}

#[test]
fn namespace_evaluation_dependencies_are_selective_per_member() {
    let a = FileId::new(3);
    let mid = FileId::new(4);
    let src_a =
        "@fret(1)\nexport fn adjust(x: Int) -> Int = x + 1\nexport fn idle(x: Int) -> Int = x + 8";
    let mut db = QueryDb::new(128);
    db.set_source(a, src_a.into());
    db.set_source(
        LIB,
        "@fret(1)\nimport \"a\" as api\nexport fn read(x: Int = api::adjust(2)) -> Int = x".into(),
    );
    db.set_manifest(LIB, [("a".into(), a)].into());

    let before = db.interface_hash(LIB).unwrap();
    let summary = db.module_summary(LIB).unwrap();
    db.set_source(a, src_a.replace("+ 8", "+ 9").into());
    // Warm the edited dependency first to isolate LIB's own recompute counters.
    let _ = db.interface_hash(a).unwrap();
    db.reset_stats();
    assert_eq!(before, db.interface_hash(LIB).unwrap());
    assert!(Arc::ptr_eq(&summary, &db.module_summary(LIB).unwrap()));
    assert_eq!(db.stats(Q::Imports).recomputes, 0);
    assert_eq!(db.stats(Q::InterfaceHash).recomputes, 0);
    assert_eq!(db.stats(Q::ModuleSummary).recomputes, 0);

    db.set_source(a, src_a.replace("+ 1", "+ 2").into());
    assert_ne!(before, db.interface_hash(LIB).unwrap());

    // Nested namespace selective evaluation.
    db.set_source(a, src_a.into());
    db.set_source(mid, "@fret(1)\nexport import \"a\" as inner".into());
    db.set_manifest(mid, [("a".into(), a)].into());
    db.set_source(
        APP,
        "@fret(1)\nimport \"mid\" as outer\nexport fn read(x: Int = outer::inner::adjust(2)) -> Int = x"
            .into(),
    );
    db.set_manifest(APP, [("mid".into(), mid)].into());
    let nested_before = db.interface_hash(APP).unwrap();
    let nested_summary = db.module_summary(APP).unwrap();
    db.set_source(a, src_a.replace("+ 8", "+ 10").into());
    let _ = db.interface_hash(mid).unwrap();
    db.reset_stats();
    assert_eq!(nested_before, db.interface_hash(APP).unwrap());
    assert!(Arc::ptr_eq(
        &nested_summary,
        &db.module_summary(APP).unwrap()
    ));
    assert_eq!(db.stats(Q::Imports).recomputes, 0);
    assert_eq!(db.stats(Q::InterfaceHash).recomputes, 0);
    assert_eq!(db.stats(Q::ModuleSummary).recomputes, 0);
    db.set_source(a, src_a.replace("+ 1", "+ 3").into());
    assert_ne!(nested_before, db.interface_hash(APP).unwrap());
}

#[test]
fn generic_eval_implementation_alpha_normalizes_type_params() {
    let base = "fn identity<T>(x: T) -> T {\n    let copy: T = x\n    copy\n}\nexport fn read(x: Int = identity::<Int>(1)) -> Int = x";
    let renamed = "fn identity<U>(x: U) -> U {\n    let copy: U = x\n    copy\n}\nexport fn read(x: Int = identity::<Int>(1)) -> Int = x";
    assert_eq!(module_hash(base), module_hash(renamed));

    let qualified =
        "fn helper<T>(x: ns::T) -> ns::T = x\nexport fn read(x: Int = helper::<Int>(1)) -> Int = x";
    let qualified_renamed =
        "fn helper<U>(x: ns::U) -> ns::U = x\nexport fn read(x: Int = helper::<Int>(1)) -> Int = x";
    assert_ne!(module_hash(qualified), module_hash(qualified_renamed));

    let value_id = "const seed: Int = 1\nfn helper<T>(x: T) -> Int {\n    let copy: T = x\n    seed\n}\nexport fn read(x: Int = helper::<Int>(1)) -> Int = x";
    assert_eq!(
        module_hash(value_id),
        module_hash(&value_id.replace("<T>", "<U>").replace(": T", ": U"))
    );
    assert_ne!(
        module_hash(value_id),
        module_hash(&value_id.replace("= 1", "= 2"))
    );

    // Incremental reuse via copy_header preserves alpha-normalized eval_fingerprint.
    let mut db = QueryDb::default();
    let dormant = "@fret(1)\nfn identity<T>(x: T) -> T = x\nexport fn read(x: Int = 0) -> Int = x";
    db.set_source(LIB, dormant.into());
    let _ = db.item_tree(LIB).unwrap();
    let active = dormant.replace("= 0", "= identity::<Int>(1)");
    db.set_source(LIB, active.clone().into());
    assert_eq!(db.item_tree(LIB).unwrap(), checked(&active).items);
}

#[test]
fn owner_qualified_and_source_map_reject_cross_file_and_handle_insertion_shifts() {
    let same = "@fret(1)\ncomponent Foo() { text(\"same\") }\ncomponent Bar() { text(\"v0\") }";
    let mut db = QueryDb::new(64);
    db.set_source(LIB, same.into());
    db.set_source(APP, same.into());
    let snap_a = db.module_snapshot(LIB).unwrap();
    let snap_b = db.module_snapshot(APP).unwrap();
    let foo_key = snap_a.items().items().iter().next().unwrap().1.key;
    let expr_id = snap_a
        .body(foo_key)
        .unwrap()
        .exprs()
        .iter()
        .next()
        .unwrap()
        .0;
    let saved = snap_a.qualify(foo_key, expr_id).unwrap();

    // Identical source in a different FileId must be rejected by every checked API.
    assert!(saved.resolve(&snap_a).is_some());
    assert!(snap_a.range(saved).is_some());
    assert_eq!(saved.resolve(&snap_b), None);
    assert_eq!(snap_b.range(saved), None);
    assert_eq!(snap_b.hir().resolve(APP, snap_b.items(), saved), None);
    assert_eq!(
        snap_b
            .source_map()
            .range_for(APP, snap_b.items(), snap_b.hir(), saved),
        None
    );

    // Inserting a declaration shifts Foo's ItemId from 0 -> 1; OwnerQualified still tracks it.
    let shifted = format!(
        "@fret(1)\nconst inserted: Int = 1\n{}",
        &same["@fret(1)\n".len()..]
    );
    db.set_source(LIB, shifted.clone().into());
    let snap_shifted = db.module_snapshot(LIB).unwrap();
    assert_ne!(snap_a.item_id(foo_key), snap_shifted.item_id(foo_key));
    assert!(saved.resolve(&snap_shifted).is_some());
    assert!(db.resolve_qualified(saved).unwrap().is_some());
    let range = snap_shifted.range(saved).unwrap();
    assert_eq!(Some(range), db.resolve_range(saved).unwrap());
    assert_eq!(
        &shifted[range.start as usize..range.end as usize],
        "\"same\""
    );

    // Unchanged reused Arc<BodyHir> still resolves after generation compaction.
    for rev in 1..=6 {
        let next = shifted.replace("\"v0\"", &format!("\"v{rev}\""));
        db.set_source(LIB, next.into());
        let snap = db.module_snapshot(LIB).unwrap();
        assert!(saved.resolve(&snap).is_some());
        assert!(snap.range(saved).is_some());
    }

    // Editing Foo itself invalidates both record and range resolution.
    let edited = shifted.replace("\"same\"", "\"changed\"");
    db.set_source(LIB, edited.into());
    let snap_edited = db.module_snapshot(LIB).unwrap();
    assert_eq!(saved.resolve(&snap_edited), None);
    assert_eq!(snap_edited.range(saved), None);
    assert_eq!(db.resolve_qualified(saved).unwrap(), None);
    assert_eq!(db.resolve_range(saved).unwrap(), None);
}

#[test]
fn empty_slot_forward_binder_parens_and_top_level_directive_canonical_name() {
    let empty_parsed = parse("@fret(1)\ncomponent Sample() { Child { fill() => slot } }");
    let empty_parens = lower(empty_parsed.cursor()).unwrap();
    empty_parens.validate().unwrap();
    let fwd = body(&empty_parens).forwards().values()[0];
    assert_eq!(fwd.kind, ForwardKind::Slot);
    assert!(fwd.has_binder_list);

    let story_src = r#"@fret(1)
@story("app.first")
@story("app.second")
export component Panel() {
    frame @theme(apply: dark) @portal_host(space: .local, clip: .panel, modal: .local) {
        @transition(prop: .opacity, duration: 150ms)
    }
}
keymap Keys {
    @shortcut("Ctrl+S", save)
}"#;
    let plain_panel = checked("@fret(1)\nexport component Panel() { frame }\nkeymap Keys {}");
    let lowered = checked(story_src);
    let mut items = lowered.items.items().iter();
    let (_, first_story) = items.next().unwrap();
    let (_, second_story) = items.next().unwrap();
    let (_, panel) = items.next().unwrap();
    let (_, keys) = items.next().unwrap();
    let mut plain_items = plain_panel.items.items().iter();
    let plain_panel_key = plain_items.next().unwrap().1.key;
    let plain_keys_key = plain_items.next().unwrap().1.key;

    assert_eq!(first_story.key.kind, ItemKind::Directive);
    assert_eq!(second_story.key.kind, ItemKind::Directive);
    assert_eq!(
        first_story.key.canonical_name,
        second_story.key.canonical_name
    );
    assert_eq!(first_story.key.disambiguator, 0);
    assert_eq!(second_story.key.disambiguator, 1);
    assert_ne!(first_story.key.canonical_name, {
        let mut h = rustc_hash::FxHasher::default();
        std::hash::Hash::hash("", &mut h);
        std::hash::Hasher::finish(&h)
    });
    assert_eq!(panel.key, plain_panel_key);
    assert_eq!(keys.key, plain_keys_key);
}
