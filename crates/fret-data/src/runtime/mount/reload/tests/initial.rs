//! Compare linked display publication with the full cascade in rendered order.
use super::*;
use crate::runtime::mount::style::{FORCE_CASCADE, TRACE_PROJECTIONS};
use fret_core::{
    PseudoState,
    layout::{LayoutPass, ViewportMetrics},
};

const ROWS: &str = r#"@fret(1)
extern readonly items: List<Int>
skin OrderRowSkin {
    w: 100%
    h: 52px
    pad_x: 24px
    align_y: .center
    bg: #ffffff
    border_bottom: { width: 1px, color: #f3f4f6 }
    when .hover { bg: #eef2ff }
}
skin StatusPillSkin { h: 22px
    pad_x: 10px
    radius: 11px
    align_y: .center }
skin CardSkin { radius: 12px
    bg: #ffffff
    box_shadow: { offset_y: 4px, blur: 12px, color: #1118271a } }
component OrderItem(order: Int) {
    row(skin: OrderRowSkin, hit: .opaque) {
        text(f"ID {order}", w: 116px, font_size: 14px, color: #6b7280, selectable: false, hit: .none)
        row(skin: StatusPillSkin, bg: order % 2 == 0 ? #dcfce7 : #ffe4e6, hit: .none) {
            text(order % 2 == 0 ? "Paid" : "Open", font_size: 12px, font_weight: 600, selectable: false)
        }
        frame(w: 1px * order, h: 6px, radius: 3px, bg: #4f46e5, hit: .none, a11y: .decorative)
        text(f"{order}", w: 120px, text_align: .end, font_size: 14px, font_weight: 600, color: #111827, selectable: false, hit: .none)
    }
}
component MessageCard(msg: Int) {
    row(w: 100%, pad_y: 16px, pad_x: 20px, gap: 12px, align_y: .start, skin: CardSkin) {
        col(w: 1fr) {
            text(f"User {msg}", font_size: 14px, font_weight: 600, selectable: false)
            text(f"Check delivery for order {msg}", w: 100%, font_size: 14px, line_height: 1.43x, color: #111827, wrap: true, selectable: false)
        }
    }
}
"#;

struct View {
    mount: MountedBundle,
    tree: UiTree,
    store: DataStore,
    path: crate::PathId,
}

fn traced<T>(cascade: bool, run: impl FnOnce() -> T) -> (T, Vec<(u64, bool)>) {
    FORCE_CASCADE.set(cascade);
    TRACE_PROJECTIONS.replace(Some(Vec::new()));
    let result = run();
    FORCE_CASCADE.set(false);
    (result, TRACE_PROJECTIONS.take().unwrap())
}

impl View {
    fn new(bundle: &FretBundle, ids: &[i64], capture: bool) -> Self {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let path = store.path("items");
        assert!(store.set(path, int_items(ids)));
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&[path])
                    .with(|o| o.capture_properties = capture),
            )
            .unwrap();
        Self {
            mount,
            tree,
            store,
            path,
        }
    }
    fn flush(&mut self) {
        self.mount.flush(&mut self.tree, &mut self.store).unwrap();
    }
    fn check(&mut self, other: &mut View) {
        for v in [&mut *self, &mut *other] {
            v.tree
                .layout(LayoutPass::new(ViewportMetrics::new([840., 600.])));
        }
        assert_eq!(self.mount.lower_faults(), other.mount.lower_faults());
        let mut work = vec![(
            self.mount.named_node("table").unwrap(),
            other.mount.named_node("table").unwrap(),
        )];
        while let Some((a, b)) = work.pop() {
            let left = &self.mount.bundle.nodes[self.mount.node_index(a).unwrap()];
            let right = &other.mount.bundle.nodes[other.mount.node_index(b).unwrap()];
            assert_eq!(left.identity, right.identity);
            assert_eq!(left.visible, right.visible);
            assert_eq!(left.structural_branch, right.structural_branch);
            assert_eq!(left.authored_display, right.authored_display);
            assert_eq!(self.tree.style(a), other.tree.style(b));
            assert_eq!(self.tree.bounds(a), other.tree.bounds(b));
            assert_eq!(self.tree.semantic_node(a), other.tree.semantic_node(b));
            assert_eq!(
                self.tree.text_content(a).map(|s| s.as_str()),
                other.tree.text_content(b).map(|s| s.as_str())
            );
            let samples = |v: &View, id| {
                v.mount
                    .bundle
                    .lifecycle
                    .tables
                    .properties
                    .get(&id)
                    .map(|props| {
                        props
                            .iter()
                            .map(|p| {
                                (
                                    p.key.clone(),
                                    p.name.clone(),
                                    p.origin,
                                    p.published.value.clone(),
                                    p.published.known,
                                )
                            })
                            .collect::<Vec<_>>()
                    })
            };
            assert_eq!(samples(self, a), samples(other, b));
            for prop in &left.props {
                let name = self.mount.bundle.program.string(prop.binding.name).unwrap();
                assert_eq!(
                    self.mount.active_property(&self.store, a, name),
                    other.mount.active_property(&other.store, b, name)
                );
            }
            assert_eq!(self.tree.children(a).len(), other.tree.children(b).len());
            work.extend(
                self.tree
                    .children(a)
                    .iter()
                    .copied()
                    .zip(other.tree.children(b).iter().copied()),
            );
        }
    }
}

#[test]
fn display_rows_admit_both_cards_and_match_cold_after_restore() {
    let all: Vec<_> = (1..=25).collect();
    for (call, width) in [("OrderItem(order: n)", 6), ("MessageCard(msg: n)", 4)] {
        let source = format!(
            "{ROWS} export component Main() {{ col {{ if true {{ col &table(w: 800px) {{ for n in items key n {{ {call} }} }} }} }} }}"
        );
        let bundle = FretBundle::compile_single_module(&source).unwrap();
        let mut view = View::new(&bundle, &all[..2], true);
        for keep in [None, Some(&all[6..]), Some(&all[10..11])] {
            if let Some(keep) = keep {
                assert!(view.store.set(view.path, int_items(keep)));
                view.flush();
            }
            assert!(view.store.set(view.path, int_items(&all)));
            let mut plan = view
                .mount
                .prepare_structure(
                    &mut view.tree,
                    &mut view.store,
                    None,
                    None,
                    Default::default(),
                )
                .unwrap()
                .unwrap();
            let ReloadPayload::KeyedLoops(keyed) = &mut plan.payload else {
                panic!("expected keyed insertion for {call}")
            };
            let entering = (all.len() - keep.map_or(2, <[i64]>::len)) * width;
            assert_eq!(keyed.display_slots_mut().2.len(), entering);
            let (_, trace) = traced(false, || {
                view.mount
                    .publish_reconciliation(*plan, &mut view.tree, &mut view.store)
                    .unwrap()
            });
            assert!(
                trace.iter().filter(|(_, fast)| *fast).count() >= entering,
                "{call}: {trace:?}"
            );
            let (mut cold, _) = traced(true, || View::new(&bundle, &all, true));
            view.check(&mut cold);
        }
    }
}

#[test]
fn initial_projection_matches_cascade_with_capture_hover_and_density() {
    let source = format!(
        r#"{ROWS}
tokens Palette as ui {{ ink: Color = #123456 }}
theme night for Palette {{ ink = #abcdef }}
theme day for Palette {{ ink = #456789 }}
export component Main() {{
    col &table(w: 800px) @theme(apply: $env.prefers_high_contrast ? night : day) {{
        for n in items key n {{
            OrderItem(order: n)
            MessageCard(msg: n)
        }}
        text("Units", w: 25vw, h: 20dp, font_size: 1rem, selectable: true)
        text("Themed", color: $ui.ink)
    }}
}}"#
    );
    let bundle = FretBundle::compile_single_module(&source).unwrap();
    for capture in [false, true] {
        let (mut fast, trace) = traced(false, || View::new(&bundle, &[3, 7], capture));
        let (mut full, oracle) = traced(true, || View::new(&bundle, &[3, 7], capture));
        assert!(oracle.iter().all(|(_, fast)| !fast));
        for node in fast.mount.bundle.nodes.iter().filter(|n| n.keyed_row) {
            assert!(
                trace.contains(&(node.identity.reload, true)),
                "{} record {}",
                node.tag,
                node.record
            );
        }
        fast.check(&mut full);
        let row = |v: &View| v.tree.children(v.mount.named_node("table").unwrap())[0];
        let idle = fast.tree.style(row(&fast)).unwrap().background;
        for hover in [true, false] {
            for v in [&mut fast, &mut full] {
                v.tree.set_pseudo_state(row(v), PseudoState::HOVERED, hover);
                v.flush();
            }
            assert_eq!(
                fast.tree.style(row(&fast)).unwrap().background != idle,
                hover
            );
            fast.check(&mut full);
        }
        for (v, cascade) in [(&mut fast, false), (&mut full, true)] {
            let env = crate::SurfaceEnvironment::new(ViewportMetrics::new([960., 720.]), 2., 1.5)
                .with_hud_scale(1.25)
                .with_font_scale(1.3)
                .with(|env| env.high_contrast = true);
            v.mount.set_surface_environment(env);
            v.flush();
            traced(cascade, || {
                v.mount.publish_nodes(&mut v.tree, &v.store).unwrap()
            });
        }
        fast.check(&mut full);
        for (a, b) in fast
            .mount
            .bundle
            .nodes
            .iter()
            .zip(full.mount.bundle.nodes.iter())
        {
            assert!(
                fast.mount.bundle.lifecycle.tables.properties.get(&a.node)
                    == full.mount.bundle.lifecycle.tables.properties.get(&b.node)
            );
        }
    }
}

#[test]
fn scoped_and_mixed_page_switches_publish_entering_rows_once() {
    use crate::{
        patch::CustomTagSpec,
        schema::{ControlPortSpec, PartSpec, PortKind, PropSpec, PropType},
    };
    const TOGGLE: CustomTagSpec = CustomTagSpec::new("toggle", &[])
        .with_properties(&[PropSpec::new("value", PropType::Bool)])
        .with_parts(&[PartSpec::required("trigger")])
        .with_control_metadata(
            &[ControlPortSpec {
                default_prop: None,
                request_action: None,
                ..ControlPortSpec::value(PortKind::Bool)
            }],
            &[],
        );
    let source = format!(
        r#"{ROWS}
extern readonly page: Int
export component Main() {{
    col {{
        if page == 1 {{
            col {{ for n in items key n {{ MessageCard(msg: n) }} }}
        }} else if page == 2 {{
            col {{
                toggle {{ row @wire(headless::Toggle::Trigger) as export part trigger }}
                for n in items key n {{ OrderItem(order: n) }}
            }}
        }} else {{ text("Home") }}
    }}
}}"#
    );
    let bundle = FretBundle::compile_single_module_with_tags(&source, &[TOGGLE]).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let items = store.path("items");
    let page = store.path("page");
    assert!(store.set(items, int_items(&[1, 2, 3])));
    assert!(store.set(page, 0.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[items, page])
                .with_tags(&[TOGGLE])
                .with(|o| o.capture_properties = true),
        )
        .unwrap();
    for (target, width) in [(1, 4), (2, 6)] {
        assert!(store.set(page, target.into()));
        let (_, trace) = traced(false, || {
            let plan = mount
                .prepare_structure(&mut tree, &mut store, None, None, Default::default())
                .unwrap()
                .unwrap();
            assert_eq!(plan.plan.scoped.is_some(), target == 1);
            mount
                .publish_reconciliation(*plan, &mut tree, &mut store)
                .unwrap();
        });
        let rows: Vec<_> = mount.bundle.nodes.iter().filter(|n| n.keyed_row).collect();
        assert_eq!(rows.len(), 3 * width);
        for node in rows {
            let hits: Vec<_> = trace
                .iter()
                .filter(|(id, _)| *id == node.identity.reload)
                .map(|(_, fast)| *fast)
                .collect();
            assert_eq!(
                hits,
                [true],
                "page {target} {} record {}",
                node.tag,
                node.record
            );
        }
    }
}
