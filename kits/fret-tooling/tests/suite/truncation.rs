use std::num::NonZeroU32;

use fret_core::{
    ActionId, EventKind, NodeKind, NodeStyle, Transform2d, UiTree,
    behaviors::{Layer, LayerKind, OpenPresentation},
    input::{DragKindId, DropTarget},
    layout::{Display, FlexDirection, LayoutPass, Length, Overflow, RootSizing, ViewportMetrics},
    semantics::{SemanticsFlags, SemanticsNode},
    text::{
        TextBoxTrim, TextLayoutCache, TextOverflow, TextShadow, TextStroke, TextStyle, WhiteSpace,
    },
};
use fret_render::Color;
use fret_tooling::oracle::{
    LayoutInput, LayoutPolicy, LayoutSource, Measurements, OracleFinding, OracleReport,
    OracleStatus, OracleVerdict, SIBLING_TRUNCATION_COLLISION_RULE, SiblingTruncationCollision,
    inspect_layout,
};

fn test_text() -> TextLayoutCache {
    let mut text = TextLayoutCache::new();
    assert!(
        text.register_font_bytes(include_bytes!(
            "../../../fret-ui-assets/assets/fret-ui-app/fonts/InterVariable.ttf"
        )) > 0
    );
    text
}

fn inspect_tree(tree: &mut UiTree, root: fret_core::NodeId) -> Vec<OracleFinding> {
    let mut text = test_text();
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([500.0, 300.0]))
            .for_root(root, RootSizing::Surface)
            .with_text(&mut text, 1.0),
    );
    inspect_layout(LayoutInput {
        tree,
        root,
        source: None,
        text: &mut text,
        text_scale: 1.0,
        policy: LayoutPolicy::Preview,
    })
    .issues
    .into_iter()
    .map(|issue| issue.finding)
    .collect()
}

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
    let mut text = test_text();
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
        .filter(|f| f.layout_rule_id() == Some(SIBLING_TRUNCATION_COLLISION_RULE))
        .collect()
}

fn tree_collisions(tree: &mut UiTree, root: fret_core::NodeId) -> Vec<OracleFinding> {
    inspect_tree(tree, root)
        .into_iter()
        .filter(|f| f.layout_rule_id() == Some(SIBLING_TRUNCATION_COLLISION_RULE))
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
    assert_eq!(f.rule_id, SIBLING_TRUNCATION_COLLISION_RULE);
    assert_eq!(
        (f.verdict, f.status),
        (OracleVerdict::Fail, OracleStatus::Enforced)
    );
    assert!(
        matches!(f.measurements, Measurements::Text { .. }),
        "v1 measurements must stay Measurements::Text: {:?}",
        f.measurements
    );
    assert_eq!(
        f.truncation_collision(),
        Some(&SiblingTruncationCollision::new(
            "Power…",
            vec!["Power cell A".into(), "Power cell B".into()]
        ))
    );
    assert_eq!(f.related_spans.len(), 2);
    assert_ne!(f.related_spans[0].span, f.related_spans[1].span);
}

#[test]
fn v1_oracle_report_round_trips_without_breaking_measurements_enum() {
    let legacy_v1 = r#"{
        "schema_version": 1,
        "verdict": "fail",
        "cannot_satisfy_constraints": false,
        "findings": [{
            "rule_id": "truncated_text",
            "verdict": "fail",
            "severity": "error",
            "status": "enforced",
            "message": "shaped text exceeds the content box or line limit",
            "node_key": "title",
            "node_id": null,
            "related_spans": [],
            "applicability": "unspecified",
            "measurements": {
                "kind": "text",
                "available": [65.0, 20.0],
                "measured": [96.0, 20.0],
                "lines": [2, 1]
            }
        }]
    }"#;
    let parsed: OracleReport = serde_json::from_str(legacy_v1).unwrap();
    assert_eq!(parsed.schema_version, 1);
    assert_eq!(parsed.findings.len(), 1);
    assert!(parsed.findings[0].truncation_collision().is_none());
    let serialized = serde_json::to_value(&parsed).unwrap();
    assert!(
        serialized["findings"][0]["measurements"]
            .get("truncation_collision")
            .is_none()
    );
    assert_eq!(serialized["findings"][0]["measurements"]["kind"], "text");

    let findings = collisions(
        r#"
        text("Power cell A", w: 65dp, truncate: true, max_lines: 1)
        text("Power cell B", w: 65dp, truncate: true, max_lines: 1)
    "#,
    );
    let mut report = OracleReport::default();
    report.push(findings[0].clone());
    let json = serde_json::to_string(&report).unwrap();
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        value["findings"][0]["rule_id"],
        SIBLING_TRUNCATION_COLLISION_RULE
    );
    assert_eq!(value["findings"][0]["measurements"]["kind"], "text");
    assert_eq!(
        value["findings"][0]["measurements"]["truncation_collision"]["visible"],
        "Power…"
    );
    let round_trip: OracleReport = serde_json::from_str(&json).unwrap();
    assert_eq!(round_trip, report);

    // Simulated legacy v1 consumer knowing only the original Measurements::Text fields.
    #[derive(serde::Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum LegacyV1Measurements {
        Text {
            available: [f32; 2],
            measured: [f32; 2],
            lines: Option<[usize; 2]>,
        },
    }
    let legacy_meas: LegacyV1Measurements =
        serde_json::from_value(value["findings"][0]["measurements"].clone()).unwrap();
    let LegacyV1Measurements::Text {
        available,
        measured,
        lines,
    } = legacy_meas;
    assert!(available[0] > 0.0 && measured[0] > 0.0 && lines.is_some());
}

#[test]
fn utf8_clusters_unbroken_words_and_wrapped_labels_follow_paint() {
    let findings = collisions(
        r#"
        text("Office café 01", w: 98dp, truncate: true, max_lines: 1)
        text("Office café 02", w: 98dp, truncate: true, max_lines: 1)
        text("PowerCellA", w: 65dp, truncate: true)
        text("PowerCellB", w: 65dp, truncate: true)
        text("Power cell A", w: 65dp, truncate: true, max_lines: 2)
        text("Power cell B", w: 65dp, truncate: true, max_lines: 2)
    "#,
    );
    let visible: Vec<_> = findings
        .iter()
        .filter_map(|f| {
            let collision = f.truncation_collision()?;
            Some((collision.visible.as_str(), collision.originals.len()))
        })
        .collect();
    assert_eq!(visible, [("Office café…", 2), ("Power…", 2)]);
    assert_eq!(
        findings[1].truncation_collision().unwrap().originals,
        ["PowerCellA", "PowerCellB"]
    );
}

#[test]
fn truncate_defaults_to_one_line_even_at_word_boundaries() {
    let findings = collisions(
        r#"
        text("PowerCellA", w: 65dp, truncate: true)
        text("PowerCellB", w: 65dp, truncate: true)
        text("Power cell A", w: 65dp, truncate: true)
        text("Power cell B", w: 65dp, truncate: true)
    "#,
    );
    assert_eq!(findings.len(), 1, "{findings:?}");
    let collision = findings[0].truncation_collision().unwrap();
    assert_eq!(collision.visible, "Power…");
    assert_eq!(
        collision.originals,
        ["Power cell A", "Power cell B", "PowerCellA", "PowerCellB"]
    );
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
    assert_eq!(
        findings[0]
            .truncation_collision()
            .map(|c| c.visible.as_str()),
        Some("Power")
    );
}

#[test]
fn middle_ellipsis_and_cutoff_rtl_tail_runs_collide_while_mixed_bidi_retained_skips() {
    // 1. MiddleEllipsis collision.
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(500.0);
            s.height = Length::Px(300.0);
            s.flex_direction = FlexDirection::Column;
        }),
    );
    for label in ["config/alpha/service.toml", "config/beta/service.toml"] {
        let node = tree
            .spawn_child(
                root,
                NodeKind::Text(label.into()),
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(130.0);
                    s.text_color = Color::WHITE;
                }),
            )
            .unwrap();
        tree.node_mut(node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|s| {
                s.font_size = Length::Px(16.0);
                s.text_overflow = TextOverflow::MiddleEllipsis;
                s.max_lines = NonZeroU32::new(1);
                s.wrap = false;
            })))
            .unwrap();
    }
    let mid = tree_collisions(&mut tree, root);
    assert_eq!(mid.len(), 1, "{mid:?}");
    let mid_info = mid[0].truncation_collision().unwrap();
    assert!(mid_info.visible.contains('…'), "{mid_info:?}");
    assert!(mid_info.visible.starts_with("config"), "{mid_info:?}");
    assert!(mid_info.visible.ends_with("toml"), "{mid_info:?}");

    // 2. Trailing ellipsis where cut-off tail runs contain RTL characters:
    // only retained LTR prefix survives, so it MUST NOT be rejected.
    let tail_rtl = collisions(
        r#"
        text("Power cell A — مرحبا بالعالم 1", w: 65dp, truncate: true, max_lines: 1)
        text("Power cell B — مرحبا بالعالم 2", w: 65dp, truncate: true, max_lines: 1)
    "#,
    );
    assert_eq!(tail_rtl.len(), 1, "{tail_rtl:?}");
    assert_eq!(
        tail_rtl[0].truncation_collision().unwrap().visible,
        "Power…"
    );

    // 3. Truly ambiguous mixed-bidi retained cut (both LTR and RTL clusters retained):
    // safely skipped without guessing.
    let mut mixed_tree = UiTree::new();
    let mixed_root = mixed_tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(500.0);
            s.height = Length::Px(300.0);
            s.flex_direction = FlexDirection::Column;
        }),
    );
    for label in ["Hi אבגדהוזחטיכלמנסעפצקרשת 1", "Hi אבגדהוזחטיכלמנסעפצקרשת 2"]
    {
        let node = mixed_tree
            .spawn_child(
                mixed_root,
                NodeKind::Text(label.into()),
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(90.0);
                    s.text_color = Color::WHITE;
                }),
            )
            .unwrap();
        mixed_tree
            .node_mut(node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|s| {
                s.font_size = Length::Px(16.0);
                s.text_overflow = TextOverflow::Ellipsis;
                s.max_lines = NonZeroU32::new(1);
                s.wrap = false;
            })))
            .unwrap();
    }
    let mixed = tree_collisions(&mut mixed_tree, mixed_root);
    assert!(
        mixed.is_empty(),
        "mixed-bidi retained cut should skip safely: {mixed:?}"
    );
}

#[test]
fn collapsed_whitespace_normalizes_comparison_key_while_preserving_raw_originals() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(500.0);
            s.height = Length::Px(300.0);
            s.flex_direction = FlexDirection::Column;
        }),
    );
    let raw_a = "  Alpha   beta   gamma 01";
    let raw_b = "Alpha beta gamma 02";
    for label in [raw_a, raw_b] {
        let node = tree
            .spawn_child(
                root,
                NodeKind::Text(label.into()),
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(95.0);
                    s.text_color = Color::WHITE;
                }),
            )
            .unwrap();
        tree.node_mut(node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|s| {
                s.font_size = Length::Px(16.0);
                s.text_overflow = TextOverflow::Ellipsis;
                s.max_lines = NonZeroU32::new(1);
                s.white_space = WhiteSpace::Normal;
            })))
            .unwrap();
    }
    let findings = tree_collisions(&mut tree, root);
    assert_eq!(findings.len(), 1, "{findings:?}");
    let info = findings[0].truncation_collision().unwrap();
    assert!(!info.visible.contains("  "), "normalized visible: {info:?}");
    assert!(info.visible.starts_with("Alpha beta"), "{info:?}");
    assert_eq!(info.originals, vec![raw_a.to_owned(), raw_b.to_owned()]);
}

#[test]
fn decorative_visible_labels_are_checked_while_secret_labels_remain_excluded() {
    let decorative = collisions(
        r#"
        text("Power cell A", w: 65dp, truncate: true, max_lines: 1, a11y: .decorative)
        text("Power cell B", w: 65dp, truncate: true, max_lines: 1, a11y: .decorative)
    "#,
    );
    assert_eq!(decorative.len(), 1, "{decorative:?}");
    assert_eq!(
        decorative[0].truncation_collision().unwrap().visible,
        "Power…"
    );

    let mut secret_tree = UiTree::new();
    let secret_root = secret_tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(500.0);
            s.height = Length::Px(300.0);
            s.flex_direction = FlexDirection::Column;
        }),
    );
    for label in ["Power cell A", "Power cell B"] {
        let node = secret_tree
            .spawn_child(
                secret_root,
                NodeKind::Text(label.into()),
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(65.0);
                    s.text_color = Color::WHITE;
                }),
            )
            .unwrap();
        secret_tree
            .node_mut(node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|s| {
                s.font_size = Length::Px(16.0);
                s.text_overflow = TextOverflow::Ellipsis;
                s.max_lines = NonZeroU32::new(1);
            })))
            .unwrap();
        secret_tree
            .node_mut(node)
            .unwrap()
            .set_semantics(Some(
                SemanticsNode::default().with(|s| s.flags |= SemanticsFlags::SECRET),
            ))
            .unwrap();
    }
    let secret = tree_collisions(&mut secret_tree, secret_root);
    assert!(
        secret.is_empty(),
        "secret labels must never leak: {secret:?}"
    );
}

#[test]
fn display_contents_wrappers_share_effective_layout_parent_but_stop_at_layer_boundaries() {
    let direct = collisions(
        r#"
        row {
            frame(display: .contents) { text("Power cell A", w: 65dp, truncate: true, max_lines: 1) }
            frame(display: .contents) { text("Power cell B", w: 65dp, truncate: true, max_lines: 1) }
        }
    "#,
    );
    assert_eq!(direct.len(), 1, "{direct:?}");

    let controls = collisions(
        r#"
        row {
            frame(display: .contents) { row(role: .button) { text("Power cell A", w: 65dp, truncate: true, max_lines: 1) } }
            frame(display: .contents) { row(role: .button) { text("Power cell B", w: 65dp, truncate: true, max_lines: 1) } }
        }
    "#,
    );
    assert_eq!(controls.len(), 1, "{controls:?}");

    // Stop at layer boundaries even if a layer root is a DOM child of the same container.
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(500.0);
            s.height = Length::Px(300.0);
            s.flex_direction = FlexDirection::Column;
        }),
    );
    let make_label = |tree: &mut UiTree, parent, text: &str| {
        let node = tree
            .spawn_child(
                parent,
                NodeKind::Text(text.into()),
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(65.0);
                    s.text_color = Color::WHITE;
                }),
            )
            .unwrap();
        tree.node_mut(node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|s| {
                s.font_size = Length::Px(16.0);
                s.text_overflow = TextOverflow::Ellipsis;
                s.max_lines = NonZeroU32::new(1);
            })))
            .unwrap();
        node
    };
    make_label(&mut tree, root, "Power cell A");
    let overlay = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.display = Display::Contents;
            }),
        )
        .unwrap();
    make_label(&mut tree, overlay, "Power cell B");
    tree.open_presentation(OpenPresentation::surface(
        root,
        Layer::new(overlay, LayerKind::Popover),
    ))
    .unwrap();
    let cross_layer = tree_collisions(&mut tree, root);
    assert!(cross_layer.is_empty(), "{cross_layer:?}");
}

#[test]
fn scrolled_box_exposing_only_empty_padding_is_not_treated_as_visible_collision() {
    // First label sits at y=0..24; second label starts at y=24 with 12dp padding,
    // so the container's 25dp clip exposes 1dp of empty padding above the glyphs (y=36..56).
    let findings = collisions(
        r#"
        col(w: 90dp, h: 25dp, overflow: .clip) {
            text("Power cell A", w: 65dp, h: 24dp, truncate: true, max_lines: 1)
            text("Power cell B", w: 89dp, h: 48dp, pad: 12dp, truncate: true, max_lines: 1)
        }
    "#,
    );
    assert!(
        findings.is_empty(),
        "empty padding inside clip must not trigger collision: {findings:?}"
    );

    // Once the clip extends past the 12dp top padding into the glyph ink, the collision appears.
    let visible = collisions(
        r#"
        col(w: 90dp, h: 48dp, overflow: .clip) {
            text("Power cell A", w: 65dp, h: 24dp, truncate: true, max_lines: 1)
            text("Power cell B", w: 89dp, h: 48dp, pad: 12dp, truncate: true, max_lines: 1)
        }
    "#,
    );
    assert_eq!(
        visible.len(),
        1,
        "glyph ink inside clip must report collision: {visible:?}"
    );
}

#[test]
fn shadowed_and_stroke_only_labels_detect_truncation_collisions() {
    // 1. Shadowed + filled text (shadow + fill pass deduplicated).
    let mut shadow_tree = UiTree::new();
    let shadow_root = shadow_tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(500.0);
            s.height = Length::Px(300.0);
            s.flex_direction = FlexDirection::Column;
        }),
    );
    for label in ["Power cell A", "Power cell B"] {
        let node = shadow_tree
            .spawn_child(
                shadow_root,
                NodeKind::Text(label.into()),
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(65.0);
                    s.text_color = Color::WHITE;
                }),
            )
            .unwrap();
        shadow_tree
            .node_mut(node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|s| {
                s.font_size = Length::Px(16.0);
                s.text_overflow = TextOverflow::Ellipsis;
                s.max_lines = NonZeroU32::new(1);
                s.shadow = Some(TextShadow {
                    offset: [1.0, 2.0],
                    color: Color::BLACK,
                });
            })))
            .unwrap();
    }
    let shadowed = tree_collisions(&mut shadow_tree, shadow_root);
    assert_eq!(shadowed.len(), 1, "{shadowed:?}");
    assert_eq!(
        shadowed[0].truncation_collision().unwrap().visible,
        "Power…"
    );

    // 2. Stroke-only text (transparent fill + visible stroke_width > 0).
    let mut stroke_tree = UiTree::new();
    let stroke_root = stroke_tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(500.0);
            s.height = Length::Px(300.0);
            s.flex_direction = FlexDirection::Column;
        }),
    );
    for label in ["Power cell A", "Power cell B"] {
        let node = stroke_tree
            .spawn_child(
                stroke_root,
                NodeKind::Text(label.into()),
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(65.0);
                    s.text_color = Color::TRANSPARENT;
                }),
            )
            .unwrap();
        stroke_tree
            .node_mut(node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|s| {
                s.font_size = Length::Px(16.0);
                s.text_overflow = TextOverflow::Ellipsis;
                s.max_lines = NonZeroU32::new(1);
                s.stroke = Some(TextStroke {
                    width: 1.5,
                    color: Color::WHITE,
                });
            })))
            .unwrap();
    }
    let stroked = tree_collisions(&mut stroke_tree, stroke_root);
    assert_eq!(stroked.len(), 1, "{stroked:?}");
    assert_eq!(stroked[0].truncation_collision().unwrap().visible, "Power…");
}

#[test]
fn scaled_clip_and_text_heights_compare_in_the_same_coordinate_space() {
    // Scaled-down clipping container (scale 0.5): 30dp local box with 16px text fits cleanly
    // in both local (20dp <= 30dp) and surface (10dp <= 15dp) space.
    let mut scaled_down = UiTree::new();
    let root = scaled_down.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(500.0);
            s.height = Length::Px(300.0);
        }),
    );
    let container = scaled_down
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(30.0);
                s.overflow_x = Overflow::Clip;
                s.overflow_y = Overflow::Clip;
            }),
        )
        .unwrap();
    scaled_down
        .node_mut(container)
        .unwrap()
        .set_transform(Transform2d {
            scale: [0.5, 0.5],
            ..Default::default()
        })
        .unwrap();
    let label = scaled_down
        .spawn_child(
            container,
            NodeKind::Text("Fits".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(180.0);
                s.height = Length::Px(30.0);
                s.text_color = Color::WHITE;
            }),
        )
        .unwrap();
    scaled_down
        .node_mut(label)
        .unwrap()
        .set_text_style(Some(
            TextStyle::default().with(|s| s.font_size = Length::Px(16.0)),
        ))
        .unwrap();
    let down_issues = inspect_tree(&mut scaled_down, root);
    assert!(
        !down_issues.iter().any(|f| f.rule_id == "truncated_text"),
        "uniform 0.5x scaled clip must not false-positive: {down_issues:?}"
    );

    // Scaled-up text (scale 2.0) inside an unscaled 30dp clipping parent overflows surface height
    // (~38dp > 30dp) even though local text height (~19dp) < 30dp.
    let mut scaled_up = UiTree::new();
    let root = scaled_up.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(500.0);
            s.height = Length::Px(300.0);
        }),
    );
    let container = scaled_up
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(30.0);
                s.overflow_x = Overflow::Clip;
                s.overflow_y = Overflow::Clip;
            }),
        )
        .unwrap();
    let label = scaled_up
        .spawn_child(
            container,
            NodeKind::Text("Overflows".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(180.0);
                s.height = Length::Px(30.0);
                s.text_color = Color::WHITE;
            }),
        )
        .unwrap();
    scaled_up
        .node_mut(label)
        .unwrap()
        .set_transform(Transform2d {
            scale: [2.0, 2.0],
            ..Default::default()
        })
        .unwrap();
    scaled_up
        .node_mut(label)
        .unwrap()
        .set_text_style(Some(
            TextStyle::default().with(|s| s.font_size = Length::Px(16.0)),
        ))
        .unwrap();
    let up_issues = inspect_tree(&mut scaled_up, root);
    assert!(
        up_issues.iter().any(|f| f.rule_id == "truncated_text"),
        "2x scaled text inside 30dp clip must report truncated_text: {up_issues:?}"
    );
}

#[test]
fn cap_alphabetic_max_lines_height_check_uses_retained_trimmed_block_height() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(500.0);
            s.height = Length::Px(300.0);
        }),
    );
    // Measure trimmed display_block_height vs untrimmed first semantic line height.
    let probe = tree
        .spawn_child(
            root,
            NodeKind::Text("Power cell alpha beta".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(65.0);
                s.height = Length::Px(40.0);
                s.overflow_y = Overflow::Clip;
                s.text_color = Color::WHITE;
            }),
        )
        .unwrap();
    tree.node_mut(probe)
        .unwrap()
        .set_text_style(Some(TextStyle::default().with(|s| {
            s.font_size = Length::Px(16.0);
            s.text_overflow = TextOverflow::Ellipsis;
            s.max_lines = NonZeroU32::new(1);
            s.text_box_trim = TextBoxTrim::CapAlphabetic;
        })))
        .unwrap();
    let mut text = test_text();
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([500.0, 300.0]))
            .for_root(root, RootSizing::Surface)
            .with_text(&mut text, 1.0),
    );
    let trimmed_height = text.display_block_height(&tree, probe).unwrap();
    let untrimmed_first_line = text.semantic_lines(&tree, probe).next().unwrap().1.height;
    assert!(
        trimmed_height + 0.5 < untrimmed_first_line,
        "expected CapAlphabetic trim ({trimmed_height}) < untrimmed line ({untrimmed_first_line})"
    );
    // Pick a box height strictly between trimmed_height and untrimmed_first_line.
    let midpoint = (trimmed_height + untrimmed_first_line) * 0.5;
    tree.node_mut(probe)
        .unwrap()
        .edit_style(|s| s.height = Length::Px(midpoint))
        .unwrap();
    let issues = inspect_tree(&mut tree, root);
    assert!(
        !issues.iter().any(|f| f.rule_id == "truncated_text"),
        "CapAlphabetic trimmed 1-line block ({trimmed_height}) fits {midpoint}: {issues:?}"
    );
}

#[test]
fn drop_targets_and_drop_event_handlers_are_checked_as_interactive_for_zero_extent() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(300.0);
            s.height = Length::Px(200.0);
            s.flex_direction = FlexDirection::Column;
        }),
    );
    let registered = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(0.0);
                s.height = Length::Px(24.0);
            }),
        )
        .unwrap();
    tree.set_drop_target(registered, Some(DropTarget::new(DragKindId(7))));

    let handled = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(40.0);
                s.height = Length::Px(0.0);
            }),
        )
        .unwrap();
    tree.set_event_actions(handled, &[(EventKind::Drop, ActionId(1))]);

    let spacer = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(0.0);
                s.height = Length::Px(12.0);
            }),
        )
        .unwrap();

    let issues = inspect_tree(&mut tree, root);
    assert!(
        issues
            .iter()
            .any(|f| f.rule_id == "zero_width" && f.node_id == Some(registered)),
        "drop_target with 0 width must fail: {issues:?}"
    );
    assert!(
        issues
            .iter()
            .any(|f| f.rule_id == "zero_height" && f.node_id == Some(handled)),
        "Drop event handler with 0 height must fail: {issues:?}"
    );
    assert!(
        !issues.iter().any(|f| f.node_id == Some(spacer)),
        "non-interactive spacer should not fail: {issues:?}"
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
