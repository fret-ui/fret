use fret_core::{
    UiTree,
    layout::{LayoutPass, RootSizing, ViewportMetrics},
    text::TextLayoutCache,
};
use fret_tooling::oracle::{
    LayoutInput, LayoutPolicy, LayoutSource, Measurements, OracleFinding, OracleStatus,
    OracleVerdict, inspect_layout,
};

fn inspect(body: &str) -> Vec<OracleFinding> {
    let source = format!(
        r#"@fret(1)
export component Main() {{ col(w: 500dp, h: 300dp, font_size: 16px) {{ {body} }} }}"#
    );
    let blueprint = fret_data::parse_blueprint(&source).unwrap();
    let compiled = blueprint.compile(&[]).unwrap();
    let mut tree = UiTree::new();
    let mut store = fret_data::DataStore::new();
    let mount = compiled
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let root = mount.root();
    let mut text = TextLayoutCache::new();
    assert!(
        text.register_font_bytes(include_bytes!(
            "../../../fret-ui-assets/assets/fret-ui-app/fonts/InterVariable.ttf"
        )) > 0
    );
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([500.0, 300.0]))
            .for_root(root, RootSizing::Surface)
            .with_text(&mut text, 1.0),
    );
    inspect_layout(LayoutInput {
        tree: &tree,
        root,
        source: Some(LayoutSource {
            store: &store,
            mount: &mount,
            blueprint: Some(compiled.documents()),
            uri: "fixture.fret",
        }),
        text: &mut text,
        text_scale: 1.0,
        policy: LayoutPolicy::Preview,
    })
    .issues
    .into_iter()
    .map(|issue| issue.finding)
    .collect()
}

fn collisions(body: &str) -> Vec<OracleFinding> {
    inspect(body)
        .into_iter()
        .filter(|f| f.layout_rule_id() == Some("layout.sibling_truncation_collision"))
        .collect()
}

#[test]
fn direct_siblings_use_the_shaped_prefix_and_report_both_source_spans() {
    let findings = collisions(
        r#"
        text("Power cell A", w: 65dp, truncate: true, max_lines: 1)
        text("Power cell B", w: 65dp, truncate: true, max_lines: 1)
    "#,
    );
    assert_eq!(findings.len(), 1, "{findings:?}");
    let f = &findings[0];
    assert_eq!(
        (f.verdict, f.status),
        (OracleVerdict::Fail, OracleStatus::Enforced)
    );
    assert_eq!(
        f.measurements,
        Measurements::SiblingTruncationCollision {
            visible: "Power…".into(),
            originals: vec!["Power cell A".into(), "Power cell B".into()]
        }
    );
    assert_eq!(f.related_spans.len(), 2);
    assert_ne!(f.related_spans[0].span, f.related_spans[1].span);
}

#[test]
fn utf8_clusters_unbroken_words_and_wrapped_labels_follow_paint() {
    let findings = collisions(
        r#"
        text("Office café 01", w: 98dp, truncate: true, max_lines: 1)
        text("Office café 02", w: 98dp, truncate: true, max_lines: 1)
        text("PowerCellA", w: 65dp, truncate: true)
        text("PowerCellB", w: 65dp, truncate: true)
        text("Power cell A", w: 65dp, truncate: true)
        text("Power cell B", w: 65dp, truncate: true)
    "#,
    );
    let visible: Vec<_> = findings
        .iter()
        .filter_map(|f| match &f.measurements {
            Measurements::SiblingTruncationCollision { visible, originals } => {
                Some((visible.as_str(), originals.len()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(visible, [("Office café…", 2), ("Power…", 2)]);
}

#[test]
fn hard_line_limit_preserves_the_first_visible_line_without_a_marker() {
    let findings = collisions(
        r#"
        text("Power cell A", w: 65dp, max_lines: 1)
        text("Power cell B", w: 65dp, max_lines: 1)
    "#,
    );
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(
        matches!(&findings[0].measurements, Measurements::SiblingTruncationCollision {visible, ..} if visible == "Power")
    );
}

#[test]
fn nested_labels_are_compared_across_sibling_controls_and_items() {
    for role in ["button", "list_item"] {
        let findings = collisions(&format!(
            r#"
            row(role: .{role}) {{ col {{ text("Vault Lighting Scene 01", w: 85dp, truncate: true, max_lines: 1) }} }}
            row(role: .{role}) {{ col {{ text("Vault Lighting Scene 02", w: 85dp, truncate: true, max_lines: 1) }} }}
        "#
        ));
        assert_eq!(findings.len(), 1, "{role}: {findings:?}");
        assert!(findings[0].message.contains("Vault Lighting Scene 02"));
    }
}

#[test]
fn narrow_labels_must_be_visible_distinct_and_actually_elided() {
    for (first, second, width) in [
        ("Alpha setting", "Beta setting", 60),
        ("Power cell A", "Power cell B", 200),
        ("Power cell A", "Power cell A", 65),
        ("Power cell A", "Power…", 65),
        ("Power cell A", "Power cell B", 2),
        ("Edit", "Edit", 20),
    ] {
        let findings = collisions(&format!(
            r#"
            text("{first}", w: {width}dp, truncate: true, max_lines: 1)
            text("{second}", w: {width}dp, truncate: true, max_lines: 1)
        "#
        ));
        assert!(findings.is_empty(), "{findings:?}");
    }
    for option in ["opacity: 0.0", "visible: false", "display: .none"] {
        let findings = collisions(&format!(
            r#"
            text("Power cell A", w: 65dp, truncate: true, max_lines: 1)
            text("Power cell B", w: 65dp, truncate: true, max_lines: 1, {option})
        "#
        ));
        assert!(findings.is_empty(), "{findings:?}");
    }
}

#[test]
fn separate_toolbars_do_not_collide() {
    assert!(
        collisions(
            r#"
        row { row(role: .button) { text("Power cell A", w: 65dp, truncate: true, max_lines: 1) } }
        row { row(role: .button) { text("Power cell B", w: 65dp, truncate: true, max_lines: 1) } }
    "#
        )
        .is_empty()
    );
}

#[test]
fn fully_clipped_sibling_is_excluded_from_collisions() {
    let findings = collisions(
        r#"
        col(w: 90dp, h: 25dp, gap: 10dp, overflow: .clip) {
            text("Power cell A", w: 65dp, truncate: true, max_lines: 1)
            text("Power cell B", w: 65dp, truncate: true, max_lines: 1)
        }
    "#,
    );
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn clipped_height_is_checked_even_on_an_ellipsized_label() {
    for height in [8, 32] {
        let findings = inspect(&format!(
            r#"text("Power cell A", w: 65dp, h: {height}dp, truncate: true, max_lines: 1, overflow: .clip)"#
        ));
        assert_eq!(
            findings.iter().any(|f| f.rule_id == "truncated_text"),
            height == 8,
            "{findings:?}"
        );
    }
}
