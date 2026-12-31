//! Compare linked display publication with the full cascade in rendered order.
use super::*;
use crate::runtime::mount::style::{FORCE_CASCADE, TRACE_PROJECTIONS};
use fret_core::{
    Direction, PseudoState,
    layout::{AxisSizing, LayoutPass, Length, ViewportMetrics},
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
                fast.lifecycle.tables.properties.get(&a.node)
                    == full.lifecycle.tables.properties.get(&b.node),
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
            assert_eq!(left.identity, right.identity);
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
            viewport.with(|env| env.viewport.size = [800., 600.]),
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
            let width = env.viewport.size[0] / 4.;
            assert_eq!(bounds.width, width);
            assert_eq!(bounds.height, 20. * env.hud_scale);
            // Single units can stay relative until layout. Mixed units require
            // the binding itself to observe the new viewport and font scale.
            assert_eq!(fast.tree.bounds(mixed).unwrap().width, width + 1.);
            assert_eq!(
                fast.tree.effective_font_size(mixed),
                Some(Length::Px(env.viewport.root_font_size + 1.))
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
