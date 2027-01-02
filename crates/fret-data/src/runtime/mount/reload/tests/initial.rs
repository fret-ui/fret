//! Compare linked display publication with the full cascade in rendered order.
use super::*;

mod deferred;
mod identity;
use crate::runtime::mount::style::{FORCE_CASCADE, TRACE_PROJECTIONS};
use fret_core::{
    Direction, PseudoState, TextColorSpec,
    layout::{AxisSizing, LayoutPass, Length, ViewportMetrics},
};

use fret_render::Color;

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
        Self::with_flags(bundle, ids, capture, &[])
    }
    fn with_flags(bundle: &FretBundle, ids: &[i64], capture: bool, flags: &[(&str, bool)]) -> Self {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let path = store.path("items");
        let mut paths = vec![path];
        for &(name, value) in flags {
            let flag = store.path(name);
            assert!(store.set(flag, value.into()));
            paths.push(flag);
        }
        assert!(store.set(path, int_items(ids)));
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&paths)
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
    fn check_incremental(&mut self, full: &mut View) {
        self.flush();
        traced(true, || {
            full.flush();
            full.mount
                .publish_nodes(&mut full.tree, &full.store)
                .unwrap();
        });
        self.check_publication(full);
    }
    fn check_publication(&mut self, full: &mut View) {
        self.check(full);
        // These mounts share instance numbering, so compare read dependencies too.
        let fast = &self.mount.bundle;
        let full = &full.mount.bundle;
        for (a, b) in fast.nodes.iter().zip(full.nodes.iter()) {
            assert!(
                match (
                    fast.lifecycle.tables.properties.get(&a.node),
                    full.lifecycle.tables.properties.get(&b.node)
                ) {
                    (Some(x), Some(y)) => x.matches(a.instance, y, b.instance),
                    (None, None) => true,
                    _ => false,
                },
                "{} record {}",
                a.tag,
                a.record
            );
        }
    }
    fn check(&mut self, other: &mut View) {
        for v in [&mut *self, &mut *other] {
            let viewport = v
                .mount
                .host
                .environment
                .map_or_else(|| ViewportMetrics::new([840., 600.]), |env| env.viewport);
            v.tree.layout(LayoutPass::new(viewport));
        }
        assert_eq!(self.mount.lower_faults(), other.mount.lower_faults());
        let mut work = vec![(
            self.mount.named_node("table").unwrap(),
            other.mount.named_node("table").unwrap(),
        )];
        while let Some((a, b)) = work.pop() {
            let left = &self.mount.bundle.nodes[self.mount.node_index(a).unwrap()];
            let right = &other.mount.bundle.nodes[other.mount.node_index(b).unwrap()];
            assert_eq!(
                left.identity(&self.mount.bundle),
                right.identity(&other.mount.bundle)
            );
            assert_eq!(left.visible, right.visible);
            assert_eq!(left.structural_branch, right.structural_branch);
            assert_eq!(left.authored_display, right.authored_display);
            assert_eq!(self.tree.style(a), other.tree.style(b));
            assert_eq!(
                self.tree.effective_font_size(a),
                other.tree.effective_font_size(b)
            );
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
                                    p.published.origin,
                                    p.published.value.clone(),
                                    p.published.known,
                                )
                            })
                            .collect::<Vec<_>>()
                    })
            };
            assert_eq!(samples(self, a), samples(other, b));
            for prop in left.props() {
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
        for keep in [None, Some(&all[6..]), Some(&all[10..11]), Some(&all[..0])] {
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
            assert_eq!(keyed.staged_nodes(), 0);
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
        text &units("Units", w: 25vw, h: 20dp, font_size: 1rem, selectable: true)
        text &mixed("Mixed", w: 25vw + 1px, font_size: 1rem + 1px)
        text &themed("Themed", color: $ui.ink)
        text &orientation($view.is_rtl ? "rtl" : "ltr")
        text &translated(t("label"))
    }}
}}"#
    );
    let mut fs = fret_compiler::MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        r#"[package]
name = 'app'
version = '1.0.0'
role = 'app'
entry = 'src/main.fret'
[i18n]
canonical = 'locales/en.ftl'
locales = ['fr']
"#,
    );
    fs.insert_text("src/main.fret", source);
    fs.insert_text("locales/en.ftl", "label = Label");
    fs.insert_text("locales/fr.ftl", "label = Libellé");
    let bundle = FretBundle::compile_package(&fs, "", None, &Default::default()).unwrap();
    for capture in [false, true] {
        let (mut fast, trace) = traced(false, || View::new(&bundle, &[3, 7], capture));
        let (mut full, oracle) = traced(true, || View::new(&bundle, &[3, 7], capture));
        assert!(oracle.iter().all(|(_, fast)| !fast));
        for node in fast.mount.bundle.nodes.iter().filter(|n| n.keyed_row) {
            assert!(
                trace.contains(&(node.reload_identity(&fast.mount.bundle), true)),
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
        let units = fast.mount.named_node("units").unwrap();
        let mixed = fast.mount.named_node("mixed").unwrap();
        let themed = fast.mount.named_node("themed").unwrap();
        let original = fast.tree.bounds(units).unwrap();
        let font = fast.tree.effective_font_size(mixed);
        let ink = fast.tree.style(themed).unwrap().text_color;
        let viewport = crate::SurfaceEnvironment::new(ViewportMetrics::new([960., 720.]), 2., 1.5);
        let dense = viewport.with_hud_scale(1.25);
        let scaled = dense.with_font_scale(1.3);
        for env in [
            viewport.with(|env| env.viewport = env.viewport.with_size([800., 600.])),
            viewport,
            dense,
            scaled,
            scaled.with(|env| env.high_contrast = true),
        ] {
            for v in [&mut fast, &mut full] {
                v.mount.set_surface_environment(env);
            }
            fast.check_incremental(&mut full);
            let bounds = fast.tree.bounds(units).unwrap();
            let width = env.viewport.size()[0] / 4.;
            assert_eq!(bounds.width, width);
            assert_eq!(bounds.height, 20. * env.hud_scale);
            // Single units can stay relative until layout. Mixed units require
            // the binding itself to observe the new viewport and font scale.
            assert_eq!(fast.tree.bounds(mixed).unwrap().width, width + 1.);
            assert_eq!(
                fast.tree.effective_font_size(mixed),
                Some(Length::Px(env.viewport.root_font_size() + 1.))
            );
            assert_eq!(
                fast.tree.style(themed).unwrap().text_color != ink,
                env.high_contrast
            );
        }
        let updated = fast.tree.bounds(units).unwrap();
        assert_ne!(original.width, updated.width);
        assert_ne!(original.height, updated.height);
        assert_ne!(font, fast.tree.effective_font_size(mixed));

        let orientation = fast.mount.named_node("orientation").unwrap();
        for (direction, expected) in [(Direction::Rtl, "rtl"), (Direction::Ltr, "ltr")] {
            for v in [&mut fast, &mut full] {
                v.tree.set_root_language(direction, None);
            }
            fast.check_incremental(&mut full);
            assert_eq!(
                fast.tree.text_content(orientation).unwrap().as_str(),
                expected
            );
        }
        let translated = fast.mount.named_node("translated").unwrap();
        for (locale, expected) in [("fr", "Libellé"), ("en", "Label")] {
            for v in [&mut fast, &mut full] {
                v.store.set_system_locale(Some(locale), Direction::Ltr);
            }
            fast.check_incremental(&mut full);
            assert_eq!(
                fast.tree.text_content(translated).unwrap().as_str(),
                expected
            );
        }

        // Check explicit full publication separately from incremental subscriptions.
        for (v, cascade) in [(&mut fast, false), (&mut full, true)] {
            traced(cascade, || {
                v.mount.publish_nodes(&mut v.tree, &v.store).unwrap()
            });
        }
        fast.check_publication(&mut full);
    }
}

fn enter_branch(
    bundle: &FretBundle,
    capture: bool,
    force: bool,
    mut inspect: impl FnMut(
        &UiTree,
        &MountedBundle,
        &mut DataStore,
        crate::patch::ControllerCandidate<'_>,
    ),
) -> (UiTree, MountedBundle, DataStore) {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let expanded = store.path("expanded");
    assert!(store.set(expanded, false.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[expanded])
                .with(|o| o.capture_properties = capture),
        )
        .unwrap();
    assert!(store.set(expanded, true.into()));
    let plan = mount
        .prepare_structure(
            &mut tree,
            &mut store,
            None,
            None,
            BundleReconcile {
                force,
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(plan.plan.scoped.is_some(), !force);
    assert_eq!(plan.candidate().unwrap().scratch.full_projections, 1);
    plan.prepare_controllers(
        &mount,
        None,
        &mut store,
        &Default::default(),
        |store, candidate, _| {
            inspect(&tree, &mount, store, candidate);
        },
    );
    mount
        .publish_reconciliation(*plan, &mut tree, &mut store)
        .unwrap();
    (tree, mount, store)
}

#[test]
fn preflight_resolves_inherited_skin_states_on_the_first_pass() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly expanded: Bool
skin Dim {
    opacity: 1.0
    when .disabled { opacity: 0.25 }
    when .readonly { opacity: 0.5 }
}
export component Main() {
    col {
        if expanded {
            col(disabled: true) { frame(skin: Dim) }
            col(read_only: true) { frame(skin: Dim) }
        }
    }
}"#,
    )
    .unwrap();
    for force in [false, true] {
        let mut samples = Vec::new();
        let (tree, mount, store) = enter_branch(&bundle, true, force, |_, _, store, candidate| {
            if candidate.tag() == "frame" {
                let opacity = candidate.property(store, "opacity").unwrap();
                assert_eq!(
                    candidate.evaluated_properties(store).as_slice(),
                    &[("opacity", opacity.clone())]
                );
                samples.push((
                    candidate.anchor(),
                    opacity,
                    candidate.has_active_property("opacity"),
                ));
            }
        });
        assert_eq!(samples.len(), 2);
        for ((anchor, opacity, active), expected) in samples.into_iter().zip([0.25_f32, 0.5]) {
            let id = anchor.node().unwrap();
            assert_eq!(
                tree.style(id).unwrap().opacity.to_bits(),
                expected.to_bits()
            );
            assert_eq!(mount.active_property(&store, id, "opacity"), Some(&opacity));
            assert!(active && mount.has_active_property(id, "opacity"));
        }
    }
}

#[test]
fn preflight_preserves_decorative_branch_availability() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly expanded: Bool
export component Main() {
    col {
        if expanded {
            frame(a11y: .decorative) { row { text("Hidden") } }
            frame(a11y: expanded ? .decorative : .auto)
            frame(a11y: .auto)
        }
    }
}"#,
    )
    .unwrap();
    for force in [false, true] {
        for capture in [false, true] {
            let mut samples = Vec::new();
            let (tree, _, _) = enter_branch(&bundle, capture, force, |_, _, _, candidate| {
                if matches!(candidate.tag(), "frame" | "row" | "text") {
                    samples.push((candidate.anchor(), candidate.is_available()));
                }
            });
            let expected = [false, false, false, false, true];
            assert_eq!(samples.len(), expected.len());
            for ((anchor, available), expected) in samples.into_iter().zip(expected) {
                assert_eq!(tree.is_available(anchor.node().unwrap()), expected);
                assert_eq!(available, expected, "force={force}, capture={capture}");
            }
        }
    }
}

#[test]
fn preflight_resolves_anonymous_scroll_viewports() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly expanded: Bool
export component Main() {
    row {
        if expanded {
            row(h: 200px, pad_y: 10px) {
                col(h: 50px, overflow_y: .scroll) { text("Fixed") }
                col(h: 50%, overflow_y: .scroll) { text("Relative") }
            }
        }
    }
}"#,
    )
    .unwrap();
    for force in [false, true] {
        let mut heights = Vec::new();
        enter_branch(&bundle, false, force, |tree, mount, store, candidate| {
            if candidate.tag() == "col" {
                heights.push(candidate.vertical_scroll_viewport(&candidate, tree, mount, store));
            }
        });
        assert_eq!(
            heights,
            [50., 90.].map(|px| Some((None, Some(AxisSizing::Length(Length::Px(px))))))
        );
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
            &[ControlPortSpec::value(PortKind::Bool)
                .with_default_prop(None)
                .with_request_action(None)],
            &[],
        );
    let source = format!(
        r#"{ROWS}
extern readonly page: Int
export component Main() {{
    col {{
        if page == 1 {{
            col(overflow: .clip) {{ for n in items key n {{ MessageCard(msg: n); OrderItem(order: n) }} }}
        }} else if page == 2 {{
            col(overflow: .clip) {{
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
    for (target, width) in [(1, 10), (2, 6)] {
        assert!(store.set(page, target.into()));
        let (_, trace) = traced(false, || {
            let plan = mount
                .prepare_structure(&mut tree, &mut store, None, None, Default::default())
                .unwrap()
                .unwrap();
            assert_eq!(plan.plan.scoped.is_some(), target == 1);
            let candidate = plan.candidate().unwrap();
            assert_eq!(
                candidate
                    .bundle
                    .nodes
                    .iter()
                    .filter(|n| n.keyed_row)
                    .count(),
                width
            );
            mount
                .publish_reconciliation(*plan, &mut tree, &mut store)
                .unwrap();
        });
        let rows: Vec<_> = mount.bundle.nodes.iter().filter(|n| n.keyed_row).collect();
        assert_eq!(rows.len(), 3 * width);
        for node in rows {
            let hits: Vec<_> = trace
                .iter()
                .filter(|(id, _)| *id == node.reload_identity(&mount.bundle))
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

fn detailed_orders() -> String {
    // Keep the full order row shape, with a scalar standing in for its record.
    [ROWS, r#"
component DetailedOrder(n: Int) {
    row(skin: OrderRowSkin, hit: .opaque) {
        text(f"ID {n}", w: 116px, font_size: 14px, color: #6b7280, selectable: false, hit: .none)
        row(w: 300px, gap: 12px, align_y: .center, hit: .none) {
            row(w: 28px, h: 28px, radius: 14px, bg: n == 1 ? #f87171 : #60a5fa, align_x: .center, align_y: .center, hit: .none) {
                text(f"{n}", font_size: 11px, font_weight: 600, color: #ffffff, selectable: false, hit: .none)
            }
            text(f"Customer {n}", font_size: 14px, color: #111827, selectable: false, hit: .none)
        }
        row(w: 160px, align_y: .center, hit: .none) {
            row(skin: StatusPillSkin, bg: n == 1 ? #dcfce7 : #fee2e2, color: n == 1 ? #166534 : #991b1b, hit: .none) {
                text(n == 1 ? "Paid" : "Open", font_size: 12px, font_weight: 600, selectable: false, hit: .none)
            }
        }
        row(w: 1fr, align_y: .center, hit: .none) {
            row(w: 120px, h: 6px, radius: 3px, bg: #e5e7eb, hit: .none) {
                frame(w: 1px * n, h: 6px, radius: 3px, bg: #4f46e5, hit: .none, a11y: .decorative)
            }
        }
        text(f"{n}", w: 120px, text_align: .end, font_size: 14px, font_weight: 600, color: #111827, selectable: false, hit: .none)
    }
}
export component Main() {
    col &table { for n in items key n { DetailedOrder(n: n) } }
}"#].concat()
}

#[test]
fn display_templates_share_descriptors_and_only_store_dynamic_winners() {
    let bundle = FretBundle::compile_single_module(&detailed_orders()).unwrap();
    use crate::runtime::mount::style::FUSED_PUBLICATIONS;
    FUSED_PUBLICATIONS.set([0; 2]);
    let mut fast = View::new(&bundle, &[1, 2], true);
    assert_eq!(FUSED_PUBLICATIONS.get(), [5, 8]);
    let (mut full, _) = traced(true, || View::new(&bundle, &[1, 2], true));
    fast.check_publication(&mut full);
    assert!(
        fast.mount
            .bundle
            .instances
            .iter()
            .map(|f| f.identity)
            .eq(full.mount.bundle.instances.iter().map(|f| f.identity))
    );
    for (a, b) in fast
        .mount
        .bundle
        .scopes
        .iter()
        .zip(full.mount.bundle.scopes.iter())
    {
        assert_eq!(a.members.nodes, b.members.nodes);
        assert_eq!(a.members.frames, b.members.frames);
    }
    let image = &fast.mount.bundle;
    let rows: Vec<_> = image.nodes.iter().filter(|n| n.keyed_row).collect();
    let dynamic = [0, 1, 0, 1, 1, 1, 0, 2, 1, 0, 0, 1, 1];
    assert_eq!(rows.len(), 2 * dynamic.len());
    let (first, second) = rows.split_at(dynamic.len());
    assert_eq!(first.iter().map(|n| n.props().len()).sum::<usize>(), 64);
    assert_eq!(
        first
            .iter()
            .map(|n| image.lifecycle.tables.properties[&n.node].len())
            .sum::<usize>(),
        72
    );
    for ((a, b), expected) in first.iter().zip(second).zip(dynamic) {
        assert_ne!(a.instance, b.instance);
        assert!(a.props.is_empty() && b.props.is_empty());
        assert!(!a.props().is_empty() && std::ptr::eq(a.props(), b.props()));
        let left = &image.lifecycle.tables.properties[&a.node];
        let right = &image.lifecycle.tables.properties[&b.node];
        assert!(
            matches!((&left.slots, &right.slots), (Some(x), Some(y)) if std::sync::Arc::ptr_eq(x,y)),
            "{} record {}",
            a.tag,
            a.record
        );
        assert_eq!(left.values.len(), expected, "{} record {}", a.tag, a.record);
        assert_eq!(right.values.len(), expected);
        if expected == 0 {
            assert_eq!(right.values.capacity(), 0);
        }
    }
}

const CARD: &str = r#"@fret(1)
extern readonly items: List<Int>
skin Card { bg: #112233
    h: 40px
    when .hover { bg: #aabbcc } }
export component Main() {
    col &table {
        for n in items key n {
            row(skin: Card, bg: n == 1 ? #000000 : #ffffff, hit: .opaque) {
                text("Fixed", font_size: 12px, color: #111111)
            }
        }
    }
}"#;

#[test]
fn rejected_candidate_preserves_uninspected_shared_samples_and_live_reads() {
    let source = CARD
        .replace("skin Card", "extern readonly dark: Bool\nskin Card")
        .replace("n == 1 ?", "n == 1 || dark ?");
    let original = FretBundle::compile_single_module(&source).unwrap();
    let edited = FretBundle::compile_single_module(&source.replace("40px", "55px")).unwrap();
    let mut v = View::with_flags(&original, &[1, 2], true, &[("dark", false)]);
    let dark = v.store.path("dark");
    let table = v.mount.named_node("table").unwrap();
    let id = v.tree.children(table)[1];
    let occupant = v.tree.occupant_id(id).unwrap();
    let index = v.mount.node_index(id).unwrap();
    let samples = &v.mount.bundle.lifecycle.tables.properties[&id];
    let slots = samples.slots.clone().unwrap();
    assert!(Arc::ptr_eq(
        &slots,
        v.mount.bundle.lifecycle.tables.properties[&v.tree.children(table)[0]]
            .slots
            .as_ref()
            .unwrap()
    ));
    assert_eq!(samples.values.len(), 1);
    assert_eq!(samples.len(), 3);
    let snapshot = |v: &View| {
        let frame = v.mount.bundle.nodes[index].instance;
        v.mount.bundle.lifecycle.tables.properties[&id]
            .iter()
            .map(|s| {
                (
                    s.key.clone(),
                    s.published.value.clone(),
                    s.published.origin,
                    s.published.reads.expand(frame),
                )
            })
            .collect::<Vec<_>>()
    };
    let before = snapshot(&v);
    assert_eq!(before[0].0, "background");
    assert!(!before[0].3.is_empty());
    assert_eq!(v.tree.style(id).unwrap().background, Color::WHITE);
    let paths = [v.path, dark];
    let options = BundleMountOptions::default()
        .with_extern_paths(&paths)
        .with(|o| o.capture_properties = true);
    // Inject a budget failure only after the replacement has built and linked.
    let mut prepared = v
        .mount
        .prepare_full_reconciliation(
            &edited,
            "Main",
            (&v.tree, &mut v.store),
            options,
            BundleReconcile {
                mode: ReconcileMode::Reload,
                ..Default::default()
            },
        )
        .unwrap();
    let ReloadPayload::Staged { candidate, .. } = &mut prepared.payload else {
        panic!("expected staged replacement")
    };
    candidate.host.inputs.effective_max_mount_nodes = 1;
    assert!(matches!(
        v.mount.admit_mount_reconciliation(
            &mut v.tree,
            &mut v.store,
            &mut prepared,
            ReconcileAdmission::Standalone
        ),
        Err(BundleError::MountLimit {
            resource: MountLimitResource::Nodes,
            ..
        })
    ));
    drop(prepared);
    let tables = &v.mount.bundle.lifecycle.tables;
    assert!(tables.inspected_node.is_none());
    assert!(Arc::ptr_eq(
        &slots,
        tables.properties[&id].slots.as_ref().unwrap()
    ));
    assert_eq!(snapshot(&v), before);
    assert_eq!(v.tree.children(table)[1], id);
    assert_eq!(v.tree.occupant_id(id), Some(occupant));
    assert!(v.store.set(dark, true.into()));
    v.flush();
    assert_eq!(v.tree.style(id).unwrap().background, Color::BLACK);
    assert_ne!(snapshot(&v)[0].1, before[0].1);
    assert_eq!(v.tree.occupant_id(id), Some(occupant));
}

#[test]
fn on_demand_inspection_matches_tracked_skin_overrides_across_reload() {
    let source = CARD;
    let compile = |source: &str| FretBundle::compile_single_module(source).unwrap();
    let original = compile(source);
    let edited = source.replace("40px", "55px").replace("Fixed", "Updated");
    let valid = compile(&edited);
    let invalid =
        compile(&source.replace("col &table {", "col &table { row @input_seat(.unbound)"));
    let mut tracked = View::new(&original, &[1, 2], true);
    let mut on_demand = View::new(&original, &[1, 2], false);
    let row = |view: &View| view.tree.children(view.mount.named_node("table").unwrap())[1];
    let trace = |v: &View| {
        v.mount
            .style_trace(&v.tree, &v.store, row(v))
            .unwrap()
            .map(|(key, value, origin, paths)| (key.to_owned(), value.cloned(), origin, paths))
            .collect::<Vec<_>>()
    };
    let samples = &tracked.mount.bundle.lifecycle.tables.properties[&row(&tracked)];
    assert_eq!(samples.values.len(), 1);
    assert_eq!(samples.len(), 3);
    assert!(
        on_demand
            .mount
            .style_trace(&on_demand.tree, &on_demand.store, row(&on_demand))
            .is_none()
    );
    for (capture, v) in [(false, &mut on_demand), (true, &mut tracked)] {
        let paths = [v.path];
        let options = BundleMountOptions::default()
            .with_extern_paths(&paths)
            .with(|o| o.capture_properties = capture);
        let id = row(v);
        let inspect = |v: &mut View| {
            v.mount
                .inspect_style(&mut v.tree, &v.store, Some(id))
                .unwrap()
        };
        if !capture {
            inspect(v);
        }
        let before = trace(v);
        assert_eq!(before[0].0, "bg");
        assert_eq!(before[0].2, "inline");
        assert_eq!(before[0].3, [v.path]);
        assert_eq!(before[1].2, "skin");
        assert!(matches!(
            v.mount
                .reload(&invalid, "Main", &mut v.tree, &mut v.store, options),
            Err(BundleError::UnknownInputSeatRole)
        ));
        assert_eq!(trace(v), before);
        assert_eq!(row(v), id);
        v.mount
            .reload(&valid, "Main", &mut v.tree, &mut v.store, options)
            .unwrap();
        assert_eq!(row(v), id);
        if !capture {
            inspect(v);
        }
        assert_eq!(
            v.tree
                .text_content(v.tree.children(id)[0])
                .unwrap()
                .as_str(),
            "Updated"
        );
        assert_eq!(
            v.tree.style(id).unwrap().h,
            Some(AxisSizing::Length(Length::Px(55.)))
        );
        assert_ne!(trace(v), before);
    }
    for hover in [false, true, false] {
        for v in [&mut tracked, &mut on_demand] {
            v.tree.set_pseudo_state(row(v), PseudoState::HOVERED, hover);
            v.flush();
        }
        assert_eq!(trace(&tracked), trace(&on_demand));
        assert_eq!(
            tracked.tree.style(row(&tracked)),
            on_demand.tree.style(row(&on_demand))
        );
    }
}

#[test]
fn restoring_static_text_replaces_a_cached_dynamic_leaf() {
    let source = r#"@fret(1)
extern readonly items: List<Int>
export component Main() {
    col &table { for n in items key n { text("Fixed", color: #123456) } }
}"#;
    let original = FretBundle::compile_single_module(source).unwrap();
    let updated =
        FretBundle::compile_single_module(&source.replace(r#""Fixed""#, r#"f"Item {n}""#)).unwrap();
    let mut v = View::new(&original, &[1, 2], true);
    let paths = [v.path];
    let options = BundleMountOptions::default()
        .with_extern_paths(&paths)
        .with(|o| o.capture_properties = true);
    let table = v.mount.named_node("table").unwrap();
    let id = v.tree.children(table)[1];
    for (bundle, expected) in [(&updated, "Item 2"), (&original, "Fixed")] {
        v.mount
            .reload(bundle, "Main", &mut v.tree, &mut v.store, options)
            .unwrap();
        assert_eq!(v.tree.children(table)[1], id);
        assert_eq!(v.tree.text_content(id).unwrap().as_str(), expected);
        assert_eq!(
            v.mount
                .active_property(&v.store, id, "text")
                .and_then(UiValue::as_str),
            Some(expected)
        );
    }
}

#[test]
fn seeded_foreground_yields_to_disabled_inheritance_on_mount_and_insert() {
    let source = r#"@fret(1)
extern readonly items: List<Int>
extern readonly dim: Bool
extern readonly blue: Bool
skin Ink { color: #ff0000
    when .disabled { color: .inherit } }
export component Main() {
    col &table(disabled: dim, color: blue ? #0000ff : #00ff00) {
        for n in items key n { row(skin: Ink) { text("Ink") } }
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let flags = |dim, blue| [("dim", dim), ("blue", blue)];
    let mut fast = View::with_flags(&bundle, &[1, 2], true, &flags(true, false));
    let table = fast.mount.named_node("table").unwrap();
    let first = fast.tree.children(table)[0];
    for (ids, dim, blue) in [
        (&[1, 2][..], true, false),
        (&[1, 2, 3], true, false),
        (&[1, 2, 3], true, true),
        (&[1, 2, 3], false, true),
        (&[1, 2, 3], true, true),
    ] {
        let _ = fast.store.set(fast.path, int_items(ids));
        for (name, value) in flags(dim, blue) {
            let path = fast.store.path(name);
            let _ = fast.store.set(path, value.into());
        }
        fast.flush();
        let (mut cold, _) = traced(true, || {
            View::with_flags(&bundle, ids, true, &flags(dim, blue))
        });
        fast.check(&mut cold);
        let other = cold.mount.named_node("table").unwrap();
        let parent_color = if blue {
            Color::from_srgb8(0, 0, 255, 255)
        } else {
            Color::from_srgb8(0, 255, 0, 255)
        };
        assert_eq!(fast.tree.node_foreground(table), parent_color);
        assert_eq!(fast.tree.children(table).len(), ids.len());
        assert_eq!(fast.tree.children(table)[0], first);
        for (&row, &reference) in fast
            .tree
            .children(table)
            .iter()
            .zip(cold.tree.children(other))
        {
            let child = fast.tree.children(row)[0];
            let spec = fast.tree.node_text_color_spec(row);
            assert_eq!(spec, cold.tree.node_text_color_spec(reference));
            assert_eq!(
                fast.tree.node_foreground(child),
                cold.tree.node_foreground(cold.tree.children(reference)[0])
            );
            let red = Color::from_srgb8(255, 0, 0, 255);
            assert_eq!(
                spec,
                if dim {
                    TextColorSpec::Inherit
                } else {
                    TextColorSpec::Explicit(red)
                }
            );
            assert_eq!(
                fast.tree.node_foreground(child),
                if dim { parent_color } else { red }
            );
        }
    }
}

#[test]
fn captured_guarded_scalar_and_hover_flush_without_allocating() {
    use crate::runtime::mount::inspection::{PropertySample, PublishedReads};
    assert!(size_of::<PropertySample>() <= 96);
    for depth in [1, 2, 3, 6] {
        let mut body = String::from("opacity: bright ? 0.75 : 0.25");
        for _ in 0..depth {
            body = format!("when .hover {{ {body} }}");
        }
        let source = format!(
            r#"@fret(1)
extern readonly bright: Bool
export component Main() {{ frame &target(hit: .opaque) {{ {body} }} }}"#
        );
        let bundle = FretBundle::compile_single_module(&source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let bright = store.path("bright");
        assert!(store.set(bright, false.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&[bright])
                    .with(|o| o.capture_properties = true),
            )
            .unwrap();
        let id = mount.named_node("target").unwrap();
        let mut cycle = || {
            for (hover, light) in [(true, false), (true, true), (false, false)] {
                tree.set_pseudo_state(id, PseudoState::HOVERED, hover);
                let _ = store.set(bright, light.into());
                mount.flush(&mut tree, &mut store).unwrap();
                if hover {
                    let samples = &mount.bundle.lifecycle.tables.properties[&id];
                    let opacity = samples.iter().find(|s| s.key == "opacity").unwrap();
                    assert!(
                        matches!(&opacity.published.reads, PublishedReads::Many(reads) if reads.len() == depth + 1)
                    );
                    assert_eq!(
                        tree.style(id).unwrap().opacity.to_bits(),
                        (if light { 0.75_f32 } else { 0.25_f32 }).to_bits()
                    );
                }
            }
        };
        cycle();
        cycle();
        let measured = allocation_counter::measure(|| {
            for _ in 0..16 {
                cycle();
            }
        });
        assert_eq!(measured.bytes_total, 0, "{depth} guards: {measured:?}");
    }
}

#[test]
fn empty_display_relinks_after_presentation_and_retries_failed_admission() {
    let source = format!(
        "{ROWS} export component Main() {{ col &table {{ for n in items key n {{ OrderItem(order: n) }} }} }}"
    );
    let original = FretBundle::compile_single_module(&source).unwrap();
    let edited = FretBundle::compile_single_module(
        &source
            .replace("#ffffff", "#00ff00")
            .replace("#6b7280", "#ff0000"),
    )
    .unwrap();
    let mut v = View::new(&original, &[1, 2], true);
    let table = v.mount.named_node("table").unwrap();
    let _ = v.mount.take_delta(&mut v.store);
    assert!(v.store.set(v.path, int_items(&[])));
    v.flush();
    assert_eq!(v.mount.take_delta(&mut v.store).removed.len(), 12);
    let paths = [v.path];
    let options = BundleMountOptions::default()
        .with_extern_paths(&paths)
        .with(|o| o.capture_properties = true);
    let prepared = v
        .mount
        .prepare_presentation_reload(&edited, "Main", &v.tree, &v.store, options)
        .unwrap();
    v.mount
        .publish_presentation_reload(prepared, &mut v.tree, &mut v.store)
        .unwrap();
    let generation = v.mount.structure_generation();
    let high = (v.mount.bundle.nodes.len(), v.mount.bundle.instances.len());
    let ids = [42, 7, 99];
    assert!(v.store.set(v.path, int_items(&ids)));
    for fail in [true, false] {
        let mut plan = v
            .mount
            .prepare_structure(&mut v.tree, &mut v.store, None, None, Default::default())
            .unwrap()
            .unwrap();
        let ReloadPayload::KeyedLoops(keyed) = &mut plan.payload else {
            panic!("expected keyed recovery")
        };
        assert_eq!(keyed.staged_nodes(), 0);
        let (identities, frames, nodes) = keyed.display_slots_mut();
        assert_eq!(identities.capacity(), frames.len());
        assert_eq!((frames.len(), nodes.len()), (6, 18));
        if fail {
            nodes[16] += 1;
        }
        let result = v
            .mount
            .publish_reconciliation(*plan, &mut v.tree, &mut v.store);
        if fail {
            assert!(result.is_err());
            assert_eq!(v.mount.structure_generation(), generation);
            assert_eq!(
                high,
                (v.mount.bundle.nodes.len(), v.mount.bundle.instances.len())
            );
            assert!(v.tree.children(table).is_empty());
            assert_eq!(v.mount.bundle.nodes.live_len(), 1);
            assert_eq!(v.mount.bundle.instances.live_len(), 1);
            let delta = v.mount.take_delta(&mut v.store);
            assert!(
                delta.spawned.is_empty()
                    && delta.removed.is_empty()
                    && delta.sessions_reset.is_empty()
            );
        } else {
            result.unwrap();
            assert_eq!(v.mount.take_delta(&mut v.store).spawned.len(), 18);
        }
    }
    let (mut eager, _) = traced(true, || View::new(&edited, &ids, true));
    v.check(&mut eager);
}

#[test]
fn presentation_skin_edit_relinks_one_plan_for_survivors_and_insertions() {
    let source = r#"@fret(1)
extern readonly items: List<Int>
skin Ink { color: #ff0000 }
export component Main() {
    col &table { for n in items key n { row(skin: Ink, h: 20px) } }
}"#;
    let original = FretBundle::compile_single_module(source).unwrap();
    let edited = FretBundle::compile_single_module(&source.replace("#ff0000", "#00ff00")).unwrap();
    let mut ids: Vec<_> = (1..=3000).collect();
    // Populate the display cache before editing the non-empty loop.
    let mut v = View::new(&original, &ids[..2999], true);
    assert!(v.store.set(v.path, int_items(&ids)));
    v.flush();
    let table = v.mount.named_node("table").unwrap();
    let survivors = v.tree.children(table).to_vec();
    let first = v.mount.node_index(survivors[0]).unwrap();
    let old = v.mount.bundle.nodes[first].initial.clone().unwrap();
    let paths = [v.path];
    let options = BundleMountOptions::default()
        .with_extern_paths(&paths)
        .with(|o| o.capture_properties = true);
    let prepared = v
        .mount
        .prepare_replacement(
            &edited,
            "Main",
            &mut v.tree,
            &mut v.store,
            options,
            Default::default(),
        )
        .unwrap();
    assert!(matches!(prepared, PreparedBundleUpdate::Presentation(_)));
    v.mount
        .publish_replacement(prepared, &mut v.tree, &mut v.store, None, None)
        .unwrap();
    let (mut full, _) = traced(true, || View::new(&edited, &ids, true));
    v.check(&mut full);
    let updated = v.mount.bundle.nodes[first].initial.clone().unwrap();
    assert!(!Arc::ptr_eq(&old, &updated));
    for insert in [false, true] {
        if insert {
            ids.push(3001);
            assert!(v.store.set(v.path, int_items(&ids)));
            v.flush();
        }
        let rows = v.tree.children(table);
        assert_eq!(rows.len(), ids.len());
        assert_eq!(&rows[..survivors.len()], survivors);
        for &id in rows {
            let row = &v.mount.bundle.nodes[v.mount.node_index(id).unwrap()];
            assert!(row.props.is_empty());
            assert!(Arc::ptr_eq(row.initial.as_ref().unwrap(), &updated));
            assert_eq!(
                v.tree.node_foreground(id),
                Color::from_srgb8(0, 255, 0, 255)
            );
        }
    }
}

#[test]
fn distinct_empty_and_dynamic_plans_stay_compact_while_rows_share_resting_values() {
    use crate::runtime::mount::style::InitialPlan;
    assert!(size_of::<InitialPlan>() <= 112);
    let mut source = String::from(
        r#"@fret(1)
extern readonly items: List<Int>
extern readonly bright: Bool
export component Main() { col &table {
"#,
    );
    for _ in 0..64 {
        source.push_str("frame() \nframe(opacity: bright ? 1.0 : 0.5)\n");
    }
    source.push_str("for n in items key n { row(h: 16px, opacity: n == 1 ? 1.0 : 0.5) } } }");
    let bundle = FretBundle::compile_single_module(&source).unwrap();
    let v = View::with_flags(&bundle, &[1, 2, 3], true, &[("bright", true)]);
    let children = v.tree.children(v.mount.named_node("table").unwrap());
    let node = |id| &v.mount.bundle.nodes[v.mount.node_index(id).unwrap()];
    let (distinct, rows) = children.split_at(128);
    let mut plans = rustc_hash::FxHashSet::default();
    for &id in distinct {
        let n = node(id);
        let plan = n.initial.as_ref().unwrap();
        assert!(plans.insert(Arc::as_ptr(plan)));
        assert!(plan.spawn_values(&n.defaults.kind).is_none());
    }
    let plan = node(rows[0]).initial.as_ref().unwrap();
    for &id in rows {
        let n = node(id);
        assert!(Arc::ptr_eq(plan, n.initial.as_ref().unwrap()));
        assert!(plan.spawn_values(&n.defaults.kind).is_some());
    }
}

#[test]
fn hidden_and_deferred_rows_do_not_publish_a_spawn_override() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
extern readonly shown: Bool
export component Main() {
    col &table(visible: shown) { for n in items key n { row(color: #ff0000) } }
}"#,
    )
    .unwrap();
    let mut v = View::with_flags(&bundle, &[1, 2], true, &[("shown", false)]);
    let table = v.mount.named_node("table").unwrap();
    for &id in v.tree.children(table) {
        assert_eq!(v.tree.node_text_color_spec(id), TextColorSpec::Inherit);
    }
    let shown = v.store.path("shown");
    assert!(v.store.set(shown, true.into()));
    let prepared = v
        .mount
        .prepare_structure(
            &mut v.tree,
            &mut v.store,
            None,
            None,
            BundleReconcile {
                force: true,
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
    let ReloadPayload::Staged { candidate, staging } = &prepared.payload else {
        panic!("expected staged tree")
    };
    let staged = candidate.named_node("table").unwrap();
    for &id in staging.children(staged) {
        assert!(candidate.deferred_display(id).is_some());
        assert_eq!(staging.node_text_color_spec(id), TextColorSpec::Inherit);
    }
    v.mount
        .publish_reconciliation(*prepared, &mut v.tree, &mut v.store)
        .unwrap();
    for &id in v.tree.children(table) {
        assert_eq!(
            v.tree.node_text_color_spec(id),
            TextColorSpec::Explicit(Color::from_srgb8(255, 0, 0, 255))
        );
    }
}

#[test]
fn direct_string_parameter_matches_the_interpreter() {
    use crate::runtime::mount::style::LOCAL_LOADS;
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
component Label(title: String) { text(title, font_size: 12px) }
export component Main() { col &table { for n in items key n { Label(title: f"Row {n}") } } }
"#,
    )
    .unwrap();
    LOCAL_LOADS.set([0; 2]);
    let mut fast = View::new(&bundle, &[7, 9], true);
    assert_eq!(LOCAL_LOADS.take(), [2, 0]);
    let (mut full, _) = traced(true, || View::new(&bundle, &[7, 9], true));
    assert_eq!(LOCAL_LOADS.take(), [0, 0]);
    fast.check(&mut full);
}

#[test]
fn direct_record_arguments_share_storage_through_cold_and_inserted_rows() {
    use crate::runtime::mount::style;
    let bundle = FretBundle::compile_single_module(r#"@fret(1)
struct Order { id: Int, title: String }
extern readonly orders: List<Order>
component Title(order: Order) { text(order.title, color: order.id == 2 ? #001122 : #334455) }
component OrderItem(order: Order) { row(h: 20px) { Title(order: order) } }
export component Main() { col &table { for order in orders key order.id { OrderItem(order: order) } } }
"#).unwrap();
    let ty = (fret_loader::FIRST_NOMINAL_TYPE_ID..fret_loader::NULLABLE_TYPE_BIT)
        .find(|&ty| bundle.nominal_kind(ty) == Some(fret_loader::NominalTypeKind::Struct))
        .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("orders");
    let paths = [path];
    let fields = [(ty, &["id", "title"][..])];
    let options = BundleMountOptions::default()
        .with_extern_paths(&paths)
        .with_record_fields(&fields);
    let mut rows = vec![
        UiValue::from(vec![UiValue::I64(1), "One".into()]),
        UiValue::Object(
            std::collections::BTreeMap::from([
                ("id".into(), UiValue::I64(2)),
                ("title".into(), "Two".into()),
            ])
            .into(),
        ),
    ];
    assert!(store.set(path, rows.clone().into()));
    style::LOCAL_LOADS.set([0; 2]);
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(style::LOCAL_LOADS.take(), [0, 2]);
    rows.push(UiValue::from(vec![UiValue::I64(3), "Three".into()]));
    assert!(store.set(path, rows.clone().into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(style::LOCAL_LOADS.take(), [0, 1]);
    let mut count = 0;
    for (i, frame) in mount.bundle.instances.indexed() {
        for arg in &frame.actuals {
            count += 1;
            let shared = &frame.parameters[&arg.slot];
            let original = mount.bundle.instances[arg.source]
                .parameters
                .values()
                .next()
                .unwrap();
            assert!(match (shared, original) {
                (UiValue::List(a), UiValue::List(b)) => Arc::ptr_eq(a, b),
                (UiValue::Object(a), UiValue::Object(b)) => Arc::ptr_eq(a, b),
                _ => false,
            });
            let inputs = style::Inputs::app(
                &mount,
                &store,
                Some(arg.source),
                arg.theme_parent,
                Some(&tree),
            );
            let measured = allocation_counter::measure(|| {
                let value = style::argument(i, *arg, &inputs, &mut tree).unwrap();
                assert_eq!(&value, shared);
            });
            assert_eq!(measured.count_total, 0);
        }
    }
    assert_eq!(count, 6);
    let table = mount.named_node("table").unwrap();
    for (&id, expected) in tree.children(table).iter().zip(["One", "Two", "Three"]) {
        assert_eq!(
            tree.text_content(tree.children(id)[0]).unwrap().as_str(),
            expected
        );
    }
    rows[1] = UiValue::from(vec![UiValue::I64(2), UiValue::Null]);
    assert!(!store.set(path, rows.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(table).len(), 3);
    // A lazy record field must still be checked if the source is a stored
    // parameter rather than a schema-validated host write.
    let (target, arg) = mount
        .bundle
        .instances
        .indexed()
        .find_map(|(i, f)| Some((i, *f.actuals.first()?)))
        .unwrap();
    let source = &mut mount.bundle.instances[arg.source];
    *source.parameters.values_mut().next().unwrap() =
        UiValue::from(vec![UiValue::I64(1), UiValue::Null]);
    let inputs = style::Inputs::app(
        &mount,
        &store,
        Some(arg.source),
        arg.theme_parent,
        Some(&tree),
    );
    assert!(style::argument(target, arg, &inputs, &mut tree).is_none());
}

#[test]
fn hidden_rows_publish_the_reloaded_plan_on_first_show() {
    let source = r#"@fret(1)
extern readonly items: List<Int>
extern readonly shown: Bool
export component Main() {
    col &table(visible: shown) { for n in items key n { text("Old", w: 40px) } }
}"#;
    let old = FretBundle::compile_single_module(source).unwrap();
    let next =
        FretBundle::compile_single_module(&source.replace("Old", "New").replace("40px", "80px"))
            .unwrap();
    for capture in [false, true] {
        for mode in [ReconcileMode::Reload, ReconcileMode::Streaming] {
            let mut v = View::with_flags(&old, &[1, 2], capture, &[("shown", false)]);
            let table = v.mount.named_node("table").unwrap();
            let rows: [NodeId; 2] = v.tree.children(table).try_into().unwrap();
            let paths = [v.path, v.store.path("shown")];
            let check_hidden = |v: &View| {
                assert_eq!(v.tree.children(table), rows);
                for id in rows {
                    let node = &v.mount.bundle.nodes[v.mount.node_index(id).unwrap()];
                    assert!(!node.visible);
                    assert!(
                        !node
                            .features
                            .has(crate::runtime::mount::dirty::Features::SEEDED_STYLE)
                    );
                }
            };
            check_hidden(&v);
            let prepared = v
                .mount
                .prepare_reconciliation(
                    &next,
                    "Main",
                    (&mut v.tree, &mut v.store),
                    BundleMountOptions::default()
                        .with_extern_paths(&paths)
                        .with(|o| o.capture_properties = capture),
                    BundleReconcile {
                        mode,
                        ..Default::default()
                    },
                )
                .unwrap();
            assert!(matches!(prepared.payload, ReloadPayload::Staged { .. }));
            v.mount
                .publish_reconciliation(*prepared, &mut v.tree, &mut v.store)
                .unwrap();
            check_hidden(&v);
            assert!(v.store.set(paths[1], true.into()));
            v.flush();
            assert_eq!(v.tree.children(table), rows);
            let (mut cold, _) = traced(true, || {
                View::with_flags(&next, &[1, 2], capture, &[("shown", true)])
            });
            v.check(&mut cold);
            for id in rows {
                assert_eq!(v.tree.text_content(id).unwrap().as_str(), "New");
                assert_eq!(v.tree.bounds(id).unwrap().width, 80.);
            }
        }
    }
}

#[test]
fn cold_batch_limits_match_first_walk_failure_and_retry() {
    for (body, expected) in [
        (r#"row { text(f"{n}") }"#, MountLimitResource::Frames),
        (r#"row { text(f"{n}"); frame }"#, MountLimitResource::Nodes),
    ] {
        let source = r#"@fret(1)
extern readonly items: List<Int>
component Item(n: Int) { BODY }
export component Main() { col &table { for n in items key n { Item(n: n) } } }"#;
        let bundle = FretBundle::compile_single_module(&source.replace("BODY", body)).unwrap();
        let run = |cascade| {
            traced(cascade, || {
                let (mut tree, mut store) = (UiTree::new(), DataStore::new());
                let path = store.path("items");
                let paths = [path];
                let options = BundleMountOptions::default()
                    .with_extern_paths(&paths)
                    .with_max_mount_nodes(6);
                assert!(store.set(path, int_items(&[1, 2, 3, 4, 5])));
                let before = tree.len();
                let Err(BundleError::MountLimit {
                    resource,
                    attempted,
                    limit,
                }) = bundle.mount("Main", &mut tree, &mut store, options)
                else {
                    panic!("expected mount limit");
                };
                assert_eq!(tree.len(), before);
                assert_eq!(tree.layout_roots().count(), 0);
                assert!(store.set(path, int_items(&[1])));
                let mount = bundle
                    .mount("Main", &mut tree, &mut store, options)
                    .unwrap();
                (
                    (resource, attempted, limit),
                    View {
                        mount,
                        tree,
                        store,
                        path,
                    },
                )
            })
            .0
        };
        let (error, mut fast) = run(false);
        let (reference, mut full) = run(true);
        assert_eq!(error, reference);
        assert_eq!(error, (expected, 7, 6));
        assert_eq!(fast.tree.len(), full.tree.len());
        assert_eq!(
            fast.mount.bundle.instances.len(),
            full.mount.bundle.instances.len()
        );
        fast.check_publication(&mut full);
    }
}

#[test]
fn speculative_width_rollback_preserves_frame_scratch_and_cascade_results() {
    use crate::runtime::mount::style::FUSED_PUBLICATIONS;
    let source = r#"@fret(1)
extern readonly items: List<Int>
export component Main() {
    col &table { for n in items key n {
        text(f"Row {n}", h: 20px, w: f"{n}" == "2" ? 1fr : 10px)
    } }
}"#;
    for (width, fused) in [("10px", 1), ("10dp", 0)] {
        let bundle = FretBundle::compile_single_module(&source.replace("10px", width)).unwrap();
        for capture in [false, true] {
            FUSED_PUBLICATIONS.set([0; 2]);
            // The prototype is unseeded. The second row must reject the patch
            // after formatting, and the third can still use its px arm.
            let mut fast = View::new(&bundle, &[1, 2, 3], capture);
            let row = fast.tree.children(fast.mount.named_node("table").unwrap())[1];
            let node = &fast.mount.bundle.nodes[fast.mount.node_index(row).unwrap()];
            assert_eq!(
                node.initial.as_ref().unwrap().uses_dynamic_slots(),
                width == "10px"
            );
            assert_eq!(FUSED_PUBLICATIONS.get()[1], fused);
            let (mut full, _) = traced(true, || View::new(&bundle, &[1, 2, 3], capture));
            let probe = |v: &mut View| v.tree.push_scratch_str("probe").unwrap().byte_offset();
            let offset = probe(&mut full);
            assert!(offset > 0);
            assert_eq!(probe(&mut fast), offset);
            fast.check_publication(&mut full);
        }
    }
}

#[test]
fn multiple_record_arguments_follow_their_slots_through_reordered_calls() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
struct Item { title: String }
component Pair(first: Item, second: Item) { row { text(first.title); text(second.title) } }
component Relay(left: Item, right: Item) { Pair(first: right, second: left) }
export component Main(a: Item, b: Item) { Relay(left: a, right: b) }
"#,
    )
    .unwrap();
    let params = [
        ("a", UiValue::from(vec![UiValue::from("A")])),
        ("b", UiValue::from(vec![UiValue::from("B")])),
    ];
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_parameters(&params),
        )
        .unwrap();
    let mut forwarded = 0;
    for frame in mount
        .bundle
        .instances
        .iter()
        .filter(|f| !f.actuals.is_empty())
    {
        assert_eq!(frame.actuals.len(), 2);
        for (arg, expected) in
            frame
                .actuals
                .iter()
                .zip(if forwarded == 0 { [0, 1] } else { [1, 0] })
        {
            assert!(arg.read_only);
            let (UiValue::List(value), UiValue::List(original)) =
                (&frame.parameters[&arg.slot], &params[expected].1)
            else {
                panic!("expected list-backed records")
            };
            assert!(Arc::ptr_eq(value, original));
        }
        forwarded += 1;
    }
    assert_eq!(forwarded, 2);
}

#[test]
fn display_and_ordinary_skin_tiers_match() {
    let bundle=FretBundle::compile_single_module(r#"@fret(1)
extern readonly items: List<Int>
skin Feedback {opacity:0.875;when .disabled {opacity:0.25} when .hover {opacity:0.5} when .checked {opacity:0.75}}
export component Main(){col &table {for n in items key n {frame(skin:Feedback)}}}"#).unwrap();
    let (mut fast, trace) = traced(false, || View::new(&bundle, &[1, 2], true));
    let (mut full, oracle) = traced(true, || View::new(&bundle, &[1, 2], true));
    assert!(oracle.iter().all(|(_, fast)| !*fast));
    let row = |v: &View| v.tree.children(v.mount.named_node("table").unwrap())[0];
    let index = fast.mount.node_index(row(&fast)).unwrap();
    assert!(
        trace.contains(&(
            fast.mount.bundle.nodes[index].reload_identity(&fast.mount.bundle),
            true
        )),
        "{trace:?}"
    );
    for bits in 0..8 {
        for v in [&mut fast, &mut full] {
            for (i, p) in [
                PseudoState::HOVERED,
                PseudoState::CHECKED,
                PseudoState::DISABLED,
            ]
            .into_iter()
            .enumerate()
            {
                v.tree.set_pseudo_state(row(v), p, bits & (1 << i) != 0);
            }
        }
        fast.check_incremental(&mut full);
        assert_eq!(
            fast.tree.style(row(&fast)).unwrap().opacity,
            if bits & 4 != 0 {
                0.25
            } else if bits & 2 != 0 {
                0.75
            } else if bits & 1 != 0 {
                0.5
            } else {
                0.875
            }
        );
    }
}

#[test]
fn scoped_batch_and_non_batch_match_pre_and_post_layout_bounds_under_offset_parent() {
    let batch_bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly expanded: Bool
export component Main() {
    row(w: 400px, h: 300px) {
        frame(w: 100px, h: 300px)
        col(w: 300px, h: 300px) {
            frame(w: 300px, h: 50px)
            col &host (w: 200px, h: 120px) {
                if expanded {
                    row(w: 80px, h: 24px) { text("batched", w: 60px, h: 20px) }
                }
            }
        }
    }
}"#,
    )
    .unwrap();
    // Adding an explicit key disables the plain display batch path in bind_staged_nodes,
    // exercising the single-node scoped admission path for direct comparison.
    let keyed_bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly expanded: Bool
export component Main() {
    row(w: 400px, h: 300px) {
        frame(w: 100px, h: 300px)
        col(w: 300px, h: 300px) {
            frame(w: 300px, h: 50px)
            col &host (w: 200px, h: 120px) {
                if expanded {
                    row(key: "single", w: 80px, h: 24px) { text("batched", key: "leaf", w: 60px, h: 20px) }
                }
            }
        }
    }
}"#,
    )
    .unwrap();
    let viewport = ViewportMetrics::new([400.0, 300.0]);
    let run = |bundle: &FretBundle, force: bool| {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let expanded = store.path("expanded");
        assert!(store.set(expanded, false.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[expanded]),
            )
            .unwrap();
        tree.layout(LayoutPass::new(viewport));
        let host = mount.named_node("host").unwrap();
        let host_bounds = tree.bounds(host).unwrap();
        assert_eq!((host_bounds.x, host_bounds.y), (100.0, 50.0));

        assert!(store.set(expanded, true.into()));
        let plan = mount
            .prepare_structure(
                &mut tree,
                &mut store,
                None,
                None,
                BundleReconcile {
                    force,
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(plan.plan.scoped.is_some(), !force);
        mount
            .publish_reconciliation(*plan, &mut tree, &mut store)
            .unwrap();

        let host = mount.named_node("host").unwrap();
        let row = tree.children(host)[0];
        let leaf = tree.children(row)[0];
        let pre = (tree.bounds(row), tree.bounds(leaf));

        tree.layout(LayoutPass::new(viewport));
        let post = (tree.bounds(row), tree.bounds(leaf));
        (pre, post)
    };

    let (scoped_batch_pre, scoped_batch_post) = run(&batch_bundle, false);
    let (scoped_single_pre, scoped_single_post) = run(&keyed_bundle, false);
    let (full_batch_pre, full_batch_post) = run(&batch_bundle, true);
    let (full_single_pre, full_single_post) = run(&keyed_bundle, true);

    assert_eq!(scoped_batch_pre, scoped_single_pre);
    assert_eq!(scoped_batch_pre, full_batch_pre);
    assert_eq!(scoped_single_pre, full_single_pre);

    assert_eq!(scoped_batch_post, scoped_single_post);
    assert_eq!(scoped_batch_post, full_batch_post);
    assert_eq!(scoped_single_post, full_single_post);
    assert_eq!(
        (
            scoped_batch_post.0.unwrap().x,
            scoped_batch_post.0.unwrap().y
        ),
        (100.0, 50.0)
    );
}

#[test]
fn skinned_ancestors_without_matching_part_scopes_keep_scoped_and_keyed_fast_paths() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly expanded: Bool
extern readonly items: List<Int>
skin Shell { opacity: 0.9 }
skin PartHost { part badge { opacity: 0.5 } }
component Inner(expanded: Bool) {
    col(skin: Shell) {
        if expanded { text("shown") }
        col &list { for n in items key n { row { text("row") } } }
    }
}
export component Main() {
    col(skin: PartHost) {
        if expanded { frame &part_probe as part badge }
        Inner(expanded: expanded)
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let expanded = store.path("expanded");
    let items = store.path("items");
    assert!(store.set(expanded, false.into()));
    assert!(store.set(
        items,
        UiValue::from(vec![UiValue::I64(1), UiValue::I64(2), UiValue::I64(3)])
    ));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[expanded, items]),
        )
        .unwrap();

    // Keyed loop inside a plain skinned ancestor (and across an outer PartHost
    // component boundary) must stay on the keyed/scoped fast path, not full rebuild.
    assert!(store.set(
        items,
        UiValue::from(vec![UiValue::I64(3), UiValue::I64(1), UiValue::I64(2)])
    ));
    let keyed_plan = mount
        .prepare_structure(
            &mut tree,
            &mut store,
            None,
            None,
            BundleReconcile::default(),
        )
        .unwrap()
        .unwrap();
    assert!(
        matches!(keyed_plan.payload, ReloadPayload::KeyedLoops(_)),
        "expected keyed fast path under skinned ancestor without parts"
    );
    mount
        .publish_reconciliation(*keyed_plan, &mut tree, &mut store)
        .unwrap();

    // Toggle `expanded`: the outer `if` publishes `as part badge` under same-scope
    // `PartHost` so it must fall back and link `part badge` opacity = 0.5!
    assert!(store.set(expanded, true.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    let badge = mount.named_node("part_probe").unwrap();
    assert_eq!(tree.style(badge).unwrap().opacity, 0.5);

    // A plain `if` inside a `PartHost` that declares no parts stays scoped.
    let no_part_bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly expanded: Bool
skin PartHost { part badge { opacity: 0.5 } }
export component Main() {
    col(skin: PartHost) {
        frame as part badge
        if expanded { text("plain") }
    }
}"#,
    )
    .unwrap();
    let (mut tree2, mut store2) = (UiTree::new(), DataStore::new());
    let expanded2 = store2.path("expanded");
    assert!(store2.set(expanded2, false.into()));
    let mut mount2 = no_part_bundle
        .mount(
            "Main",
            &mut tree2,
            &mut store2,
            BundleMountOptions::default().with_extern_paths(&[expanded2]),
        )
        .unwrap();
    assert!(store2.set(expanded2, true.into()));
    let scoped_plan = mount2
        .prepare_structure(
            &mut tree2,
            &mut store2,
            None,
            None,
            BundleReconcile::default(),
        )
        .unwrap()
        .unwrap();
    assert!(
        scoped_plan.plan.scoped.is_some(),
        "plain branch without parts under PartHost must stay on scoped fast path"
    );
    mount2
        .publish_reconciliation(*scoped_plan, &mut tree2, &mut store2)
        .unwrap();
}
