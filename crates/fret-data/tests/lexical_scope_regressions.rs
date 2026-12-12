#![cfg(all(feature = "source", feature = "hot-reload"))]

use fret_core::{
    ChangeSource, EventKind, NodeId, NodeKind, NodeStyle, PseudoState, UiTree,
    layout::{AxisSizing, LayoutPass, Length, ViewportMetrics},
    runtime::{ThemeContextId, TokenSchemaId, TokenSlotId},
    tree::{ThemeLayoutProperty, ThemeMetricValue, ThemeScopeDiff},
};
use fret_data::{
    DataStore, ReadScopedPath, UiAction, UiValue, parse_blueprint,
    patch::MountedBlueprint,
    runtime::{BundleMountOptions, FretBundle},
};
use fret_render::Color;

const RED: Color = Color::from_linear(1.0, 0.0, 0.0, 1.0);
const BLUE: Color = Color::from_linear(0.0, 0.0, 1.0, 1.0);
const GREEN: Color = Color::from_linear(0.0, 1.0, 0.0, 1.0);

fn background(tree: &UiTree, node: NodeId) -> Color {
    tree.style(node).unwrap().background
}

fn width(tree: &UiTree, node: NodeId) -> Option<AxisSizing> {
    tree.style(node).unwrap().w
}

fn text(tree: &UiTree, node: NodeId) -> &str {
    tree.text_content(node).unwrap().as_str()
}

fn rows(keys: &[i64]) -> UiValue {
    UiValue::List(keys.iter().copied().map(UiValue::I64).collect())
}

fn mount_source(tree: &mut UiTree, store: &mut DataStore, source: &str) -> MountedBlueprint {
    parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(tree, store, "Main", Default::default())
        .unwrap()
}

fn click(
    tree: &mut UiTree,
    store: &mut DataStore,
    mount: &mut MountedBlueprint,
    node: NodeId,
) -> Vec<(String, UiValue)> {
    assert!(tree.trigger(node, &EventKind::Click, ChangeSource::Programmatic));
    store
        .publish_frame(tree, [mount])
        .unwrap()
        .into_actions()
        .map(|action| {
            let UiAction::Trigger {
                action,
                payload: Some(payload),
                ..
            } = action
            else {
                panic!("expected an action with a payload, got {action:?}");
            };
            (
                store.action_interner().resolve(action).unwrap().into(),
                payload,
            )
        })
        .collect()
}

#[test]
fn inherited_length_theme_rebuild_preserves_click_routes_and_state_paths() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut view = mount_source(
        &mut tree,
        &mut store,
        r#"@fret(1)
tokens Metrics { width: Length = 48px }
theme wide for Metrics { width = 96px }
action clicked(Int)
export component Main() {
    state count: Int = 0
    state saved: String = "initial"
    out memo: String = saved
    button &trigger(w: $Metrics.width, h: 24px) {
        on click => {
            set count = count + 1
            emit clicked(count)
        }
    }
}
"#,
    );
    let button = view.named_node("trigger").unwrap();
    let count = view.state_path(Some(button), "count").unwrap();
    let saved = view.state_path(None, "saved").unwrap();
    assert!(store.set(count, 4_i64.into()));
    assert!(store.set(saved, "retained".into()));

    for (theme, pixels, previous) in [
        (Some("wide"), 96.0, 4_i64),
        (None, 48.0, 5),
        (Some("wide"), 96.0, 6),
    ] {
        view.set_themes(&mut tree, &mut store, theme.map(Into::into))
            .unwrap();
        assert_eq!(view.named_node("trigger"), Some(button));
        assert_eq!(
            width(&tree, button),
            Some(AxisSizing::Fixed(Length::Px(pixels)))
        );
        assert_eq!(view.state_path(Some(button), "count"), Some(count));
        assert_eq!(view.state_path(None, "saved"), Some(saved));
        assert_eq!(store.get(count), Some(&previous.into()));
        assert_eq!(store.get(saved), Some(&"retained".into()));
        assert_eq!(view.output("memo"), Some(&"retained".into()));
        assert_eq!(
            click(&mut tree, &mut store, &mut view, button),
            [("clicked".into(), (previous + 1).into())]
        );
        assert_eq!(store.get(count), Some(&(previous + 1).into()));
    }
}

#[test]
fn direct_bundle_rebuilds_theme_selected_loop_rows_and_keys() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
tokens Rows { alternate: Bool = false }
theme primary for Rows { alternate = false }
theme secondary for Rows { alternate = true }
extern readonly switch_rows: Bool
extern readonly first: List<Int>
extern readonly second: List<Int>
export component Main() {
    col &list @theme(apply: switch_rows ? secondary : primary) {
        for item in ($Rows.alternate ? second : first) key item { text(f"{item}") }
    }
    col &keys @theme(apply: switch_rows ? secondary : primary) {
        for item in first key ($Rows.alternate ? item + 100 : item) { text(f"{item}") }
    }
}
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [selector, first, second] = ["switch_rows", "first", "second"].map(|name| store.path(name));
    assert!(store.set(selector, false.into()));
    assert!(store.set(first, rows(&[1, 2])));
    assert!(store.set(second, rows(&[7, 8, 9])));
    let revisions = [first, second].map(|path| store.revision(path));
    let mut view = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions {
                extern_paths: &[selector, first, second],
                ..Default::default()
            },
        )
        .unwrap();
    let list = view.named_node("list").unwrap();
    let keys = view.named_node("keys").unwrap();
    let mut keyed_nodes = tree.children(keys).to_vec();
    for (alternate, expected) in [(true, &["7", "8", "9"][..]), (false, &["1", "2"])] {
        assert!(store.set(selector, alternate.into()));
        view.flush(&mut tree, &mut store).unwrap();
        let labels = tree
            .children(list)
            .iter()
            .map(|&node| text(&tree, node))
            .collect::<Vec<_>>();
        assert_eq!(labels, expected);
        assert_eq!(tree.children(keys).len(), 2);
        assert!(
            tree.children(keys)
                .iter()
                .all(|node| !keyed_nodes.contains(node))
        );
        keyed_nodes = tree.children(keys).to_vec();
        assert_eq!([first, second].map(|path| store.revision(path)), revisions);
    }
}

#[test]
fn repeated_and_relayed_slots_keep_the_caller_theme_and_callee_arguments() {
    let source = r##"@fret(1)
tokens Palette { ink: Color = #000000; enabled: Bool = false }
tokens Density { span: Length = 10px }
theme warm for Palette { ink = #ff0000; enabled = true }
theme foundation for Palette { ink = #0000ff; enabled = false }
theme inner for Palette { ink = #00ff00; enabled = false }
theme standard for Density { span = 20px }
theme compact for Density { span = 30px }
theme roomy for Density { span = 40px }
extern readonly items: List<Int>
extern readonly highlight: Bool
component Repeat(items: List<Int>) {
    col {
        for id in items key id {
            col @theme(apply: [inner, roomy]) {
                text(f"{id}", color: $Palette.ink)
                slot body(ink: $Palette.ink, enabled: $Palette.enabled)
            }
        }
    }
}
component Relay(items: List<Int>) {
    col @theme(apply: warm) {
        Repeat(items: items) {
            fill body(ink: supplied, enabled: available, relay: true) {
                slot body(ink: supplied, enabled: available)
            }
        }
    }
}
export component Main() {
    col &base @theme(apply: [foundation, standard]) {
        col &caller @theme(apply: highlight ? [warm] : [compact]) {
            row &sibling(bg: $Palette.ink, w: $Density.span)
            Repeat &direct(items: items) {
                fill body(ink: supplied, enabled: available) {
                    col(bg: $Palette.ink, w: $Density.span) {
                        row(bg: supplied, opacity: available ? 1.0 : 0.5)
                        if $Palette.enabled { text("caller") }
                    }
                }
            }
            Relay &relayed(items: items) {
                fill body(ink: supplied, enabled: available) {
                    col(bg: $Palette.ink, w: $Density.span) {
                        row(bg: supplied, opacity: available ? 1.0 : 0.5)
                        if $Palette.enabled { text("caller") }
                    }
                }
            }
        }
    }
}
"##;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = ["items", "highlight"].map(|name| store.path(name));
    let [items, highlight] = paths;
    assert!(store.set(items, rows(&[1, 2])));
    assert!(store.set(highlight, true.into()));
    let options = BundleMountOptions {
        extern_paths: &paths,
        ..Default::default()
    };
    let mut mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let [base, caller, sibling, direct, relayed] =
        ["base", "caller", "sibling", "direct", "relayed"]
            .map(|name| mount.named_node(name).unwrap());
    let &[relay_repeat] = tree.children(relayed) else {
        panic!("expected the relayed repeat root");
    };
    let repeaters = [direct, relay_repeat];
    let initial = repeaters.map(|root| <[NodeId; 2]>::try_from(tree.children(root)).unwrap());
    let caller_scope = tree.node_theme_scope(sibling).unwrap();
    assert_eq!(tree.node_theme_scope(caller), Some(caller_scope));
    let projected = |tree: &UiTree, row: NodeId| tree.children(row)[1];
    let initial_projections = initial.map(|pair| pair.map(|row| projected(&tree, row)));
    let assert_rows = |tree: &UiTree, keys: &[&str], ink, span, shown, opacity| {
        assert_eq!(background(tree, sibling), ink);
        for repeater in repeaters {
            let row_ids = tree.children(repeater);
            assert_eq!(row_ids.len(), keys.len());
            for (&row, &key) in row_ids.iter().zip(keys) {
                let &[label, fill] = tree.children(row) else {
                    panic!("expected a callee label and a projected fill");
                };
                let scope = tree.node_theme_scope(row).unwrap();
                assert_eq!(tree.node_theme_scope(label), Some(scope));
                assert_ne!(Some(scope), tree.node_theme_scope(sibling));
                assert_eq!(tree.node_theme_scope(fill), tree.node_theme_scope(sibling));
                assert_eq!(text(tree, label), key);
                assert_eq!(tree.style(label).unwrap().text_color, GREEN);
                assert_eq!(background(tree, fill), ink);
                assert_eq!(width(tree, fill), Some(AxisSizing::Fixed(Length::Px(span))));

                let children = tree.children(fill);
                assert_eq!(children.len(), if shown { 2 } else { 1 });
                assert_eq!(background(tree, children[0]), GREEN);
                assert_eq!(tree.style(children[0]).unwrap().opacity, opacity);
                if shown {
                    assert_eq!(text(tree, children[1]), "caller");
                }
            }
        }
    };
    assert_rows(&tree, &["1", "2"], RED, 20.0, true, 0.5);

    assert!(store.set(highlight, false.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_rows(&tree, &["1", "2"], BLUE, 30.0, false, 0.5);
    assert_eq!(tree.node_theme_scope(sibling), Some(caller_scope));
    let base_context = tree.node_theme_context(base).unwrap();
    let caller_context = tree.node_theme_context(caller).unwrap();
    assert_ne!(caller_context, base_context);
    let schema_contexts = |tree: &UiTree, node| {
        let mut contexts = [TokenSchemaId(2), TokenSchemaId(3)]
            .map(|schema| tree.node_theme_context_for_schema(node, schema).unwrap());
        contexts.sort_by_key(|context| context.0);
        contexts
    };
    let mut expected = [base_context, caller_context];
    expected.sort_by_key(|context| context.0);
    assert_eq!(schema_contexts(&tree, sibling), expected);
    for (repeater, (old_rows, old_fills)) in repeaters
        .into_iter()
        .zip(initial.into_iter().zip(initial_projections))
    {
        assert_eq!(tree.children(repeater), old_rows);
        for (row, fill) in old_rows.into_iter().zip(old_fills) {
            assert_eq!(projected(&tree, row), fill);
            assert_eq!(schema_contexts(&tree, fill), expected);
            assert_ne!(schema_contexts(&tree, row), expected);
        }
    }

    assert!(store.set(items, rows(&[2, 1])));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_rows(&tree, &["2", "1"], BLUE, 30.0, false, 0.5);
    for (repeater, [first, second]) in repeaters.into_iter().zip(initial) {
        assert_eq!(tree.children(repeater), [second, first]);
    }

    assert!(store.set(items, rows(&[1])));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_rows(&tree, &["1"], BLUE, 30.0, false, 0.5);
    for (repeater, [first, second]) in repeaters.into_iter().zip(initial) {
        assert_eq!(tree.children(repeater), [first]);
        assert!(tree.kind(second).is_none());
    }

    assert!(store.set(items, rows(&[1, 2])));
    assert!(store.set(highlight, true.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_rows(&tree, &["1", "2"], RED, 20.0, true, 0.5);
    assert_eq!(tree.node_theme_scope(sibling), Some(caller_scope));
    let live = repeaters.map(|root| <[NodeId; 2]>::try_from(tree.children(root)).unwrap());
    let live_projections = live.map(|pair| pair.map(|row| projected(&tree, row)));
    for ([first, second], [old_first, old_second]) in live.into_iter().zip(initial) {
        assert_eq!(first, old_first);
        assert_ne!(second, old_second);
    }

    let unscoped = source
        .replace(" @theme(apply: [foundation, standard])", "")
        .replace(" @theme(apply: highlight ? [warm] : [compact])", "")
        .replace("1.0 : 0.5", "1.0 : 0.25");
    mount
        .reload(
            &FretBundle::compile_single_module(&unscoped).unwrap(),
            "Main",
            &mut tree,
            &mut store,
            options,
        )
        .unwrap();
    assert_eq!(mount.named_node("sibling"), Some(sibling));
    assert_eq!(tree.node_theme_scope(sibling), None);
    assert_rows(&tree, &["1", "2"], Color::BLACK, 10.0, false, 0.25);
    for (root, (ids, fills)) in repeaters
        .into_iter()
        .zip(live.into_iter().zip(live_projections))
    {
        assert_eq!(tree.children(root), ids);
        for (row, fill) in ids.into_iter().zip(fills) {
            assert_eq!(projected(&tree, row), fill);
            assert_eq!(tree.node_theme_scope(fill), None);
            assert_eq!(
                tree.node_theme_context_for_schema(fill, TokenSchemaId(2)),
                None
            );
        }
    }
}

#[test]
fn loop_readers_refresh_from_the_declaring_frame_without_a_list_write() {
    let source = r#"@fret(1)
context supplied: Int
extern readonly input: Int
extern readonly items: List<Int>
action report(Int) = "loop.report"
component Rows(items: List<Int>) {
    consume supplied as offset: Int = 0
    let doubled = offset * 2
    computed total: Int = doubled + offset
    col {
        for id in items key id {
            let row_total = total + id
            button {
                on click => emit report(row_total)
                text(f"{id}/{offset}/{doubled}/{total}/{row_total}")
            }
        }
    }
}
export component Main() {
    provide supplied: input
    Rows &rows(items: items)
}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [input, items] = ["input", "items"].map(|name| store.path(name));
    assert!(store.set(input, UiValue::I64(1)));
    assert!(store.set(items, rows(&[10, 20])));
    let mut mount = mount_source(&mut tree, &mut store, source);
    let list = mount.named_node("rows").unwrap();
    let &[first, second] = tree.children(list) else {
        panic!("expected two keyed rows");
    };
    let assert_labels = |tree: &UiTree, expected: [&str; 2]| {
        for (row, expected) in [first, second].into_iter().zip(expected) {
            let &[label] = tree.children(row) else {
                panic!("expected a row label");
            };
            assert_eq!(text(tree, label), expected);
        }
    };
    assert_labels(&tree, ["10/1/2/3/13", "20/1/2/3/23"]);

    assert!(store.set(input, UiValue::I64(3)));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(list), [first, second]);
    assert_labels(&tree, ["10/3/6/9/19", "20/3/6/9/29"]);
    assert_eq!(
        click(&mut tree, &mut store, &mut mount, second),
        [("loop.report".into(), UiValue::I64(29))]
    );

    assert!(store.set(items, rows(&[20, 10])));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(list), [second, first]);
    assert!(store.set(input, UiValue::I64(5)));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(list), [second, first]);
    assert_labels(&tree, ["10/5/10/15/25", "20/5/10/15/35"]);
    assert_eq!(
        click(&mut tree, &mut store, &mut mount, first),
        [("loop.report".into(), UiValue::I64(25))]
    );
}

#[test]
fn providers_and_event_expressions_see_their_declaring_theme() {
    let source = r##"@fret(1)
tokens Palette { ink: Color = #000000; enabled: Bool = false }
theme warm for Palette { ink = #ff0000; enabled = true }
theme cool for Palette { ink = #0000ff; enabled = false }
theme inner for Palette { ink = #00ff00; enabled = true }
context supplied_ink: Color
context supplied_enabled: Bool
extern readonly switched: Bool
action report_computed(Color) = "theme.computed"
action report_provided(Color) = "theme.provided"
component Receiver() {
    consume supplied_ink as ink: Color = #ffffff
    consume supplied_enabled as enabled: Bool = false
    let alias = ink
    computed entry_ink: Color = $Palette.ink
    col @theme(apply: inner) {
        button(bg: entry_ink) {
            when .hover { opacity: 0.5 }
            on click => {
                emit report_computed(entry_ink)
                emit report_provided(alias)
            }
        }
        row(bg: alias)
        row(bg: $Palette.ink)
        if enabled { text("provided branch") }
    }
}
export component Main() {
    col @theme(apply: switched ? cool : warm) {
        provide supplied_ink: $Palette.ink
        provide supplied_enabled: $Palette.enabled
        row &caller(bg: $Palette.ink)
        Receiver &receiver()
    }
}
"##;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let switched = store.path("switched");
    assert!(store.set(switched, false.into()));
    let mut mount = mount_source(&mut tree, &mut store, source);
    let caller = mount.named_node("caller").unwrap();
    let receiver = mount.named_node("receiver").unwrap();
    let &[button, consumed, own, branch] = tree.children(receiver) else {
        panic!("expected the provider's initial branch");
    };
    assert_eq!(text(&tree, branch), "provided branch");
    let ink = ReadScopedPath::<UiValue>::token("$Palette.ink", None);
    let enabled = ReadScopedPath::<UiValue>::token("$Palette.enabled", None);
    for (color, shown) in [(RED, true), (BLUE, false)] {
        assert_eq!(background(&tree, caller), color);
        assert_eq!(background(&tree, button), color);
        assert_eq!(background(&tree, consumed), color);
        assert_eq!(background(&tree, own), GREEN);
        assert_eq!(
            ink.get_at(&store, &mount, caller),
            Some(&UiValue::Color(color))
        );
        assert_eq!(
            ink.get_at(&store, &mount, button),
            Some(&UiValue::Color(GREEN))
        );
        assert_eq!(
            enabled.get_at(&store, &mount, caller),
            Some(&UiValue::Bool(shown))
        );
        assert_eq!(
            enabled.get_at(&store, &mount, button),
            Some(&UiValue::Bool(true))
        );
        assert_eq!(tree.children(receiver).len(), if shown { 4 } else { 3 });
        assert_eq!(&tree.children(receiver)[..3], &[button, consumed, own]);

        tree.set_pseudo_state(button, PseudoState::HOVERED, true);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.style(button).unwrap().opacity, 0.5);
        assert_eq!(
            click(&mut tree, &mut store, &mut mount, button),
            [
                ("theme.computed".into(), UiValue::Color(color)),
                ("theme.provided".into(), UiValue::Color(color)),
            ]
        );
        tree.set_pseudo_state(button, PseudoState::HOVERED, false);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.style(button).unwrap().opacity, 1.0);
        if shown {
            assert!(store.set(switched, true.into()));
            mount.flush(&mut tree, &mut store).unwrap();
        }
    }
    assert!(tree.kind(branch).is_none());
}

#[test]
fn projected_geometry_follows_lexical_reparents_and_schema_mask_changes() {
    let mut tree = UiTree::new();
    let [root, caller, alternate, callee, fill, child] =
        std::array::from_fn(|_| tree.spawn(NodeKind::Box, NodeStyle::default()));
    for (parent, child) in [
        (root, caller),
        (root, alternate),
        (root, callee),
        (callee, fill),
        (fill, child),
    ] {
        tree.append_child(parent, child).unwrap();
    }
    let schema = TokenSchemaId(2);
    let slot = TokenSlotId(0);
    let mask = [1 << schema.0, 0, 0, 0];
    let [base, lexical, physical, other, local, next] =
        [11, 12, 13, 14, 15, 16].map(ThemeContextId);
    for (context, span) in [
        (base, 20.0),
        (lexical, 30.0),
        (physical, 40.0),
        (other, 50.0),
        (next, 60.0),
    ] {
        assert!(tree.set_theme_metric_token(
            context,
            schema,
            slot,
            ThemeMetricValue::Length(Length::Px(span))
        ));
    }
    tree.mount_theme_scope(root, base, mask).unwrap();
    tree.mount_theme_scope(callee, physical, mask).unwrap();
    tree.mount_theme_scope(alternate, other, mask).unwrap();
    let own = tree.mount_theme_scope(child, local, [0; 4]).unwrap();
    assert!(tree.set_node_theme_parent(fill, Some(caller)));
    assert!(tree.bind_node_layout_token(child, ThemeLayoutProperty::Width, Some((schema, slot))));
    let assert_width = |tree: &mut UiTree, context, span| {
        assert_eq!(tree.node_theme_scope(child), Some(own));
        assert_eq!(
            tree.node_theme_context_for_schema(child, schema),
            Some(context)
        );
        tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 120.0])));
        assert_eq!(tree.bounds(child).unwrap().width, span);
    };
    assert_width(&mut tree, base, 20.0);
    let scope = tree.mount_theme_scope(caller, lexical, mask).unwrap();
    assert_eq!(tree.node_theme_scope(fill), Some(scope));
    assert_width(&mut tree, lexical, 30.0);

    assert!(tree.update_theme_scope(scope, next, [0; 4], ThemeScopeDiff::default()));
    assert_eq!(tree.node_theme_scope(fill), Some(scope));
    assert_width(&mut tree, base, 20.0);
    assert!(tree.update_theme_scope(scope, next, mask, ThemeScopeDiff::default()));
    assert_eq!(tree.node_theme_scope(fill), Some(scope));
    assert_width(&mut tree, next, 60.0);

    tree.append_child(alternate, fill).unwrap();
    assert_width(&mut tree, next, 60.0);
    assert!(tree.unmount_theme_scope(caller));
    assert_width(&mut tree, base, 20.0);
    tree.mount_theme_scope(caller, lexical, mask).unwrap();
    assert_width(&mut tree, lexical, 30.0);
    assert!(tree.set_node_theme_parent(fill, None));
    assert_width(&mut tree, other, 50.0);
}
