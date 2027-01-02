//! End-to-end v1 style lowering, including retained reprojection.
use fret_core::{
    NodeKind, UiTree,
    layout::{AxisSizing, LayoutPass, Length, Size, ViewportMetrics},
    text::{FontWeight, ResolvedTextStyle},
};
use fret_data::{
    DataStore,
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};

fn mount(body: &str) -> (UiTree, DataStore, MountedBundle) {
    let src = format!(
        r#"@fret(1)
extern readonly changed: Bool = "changed"
extern readonly amount: Number = "amount"
{body}
"#
    );
    let bundle = FretBundle::compile_single_module(&src).unwrap_or_else(|e| panic!("{src} {e:?}"));
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let changed = store.path("changed");
    assert!(store.set(changed, false.into()));
    let amount = store.path("amount");
    assert!(store.set(amount, fret_data::UiValue::F64(-10.)));
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[changed, amount]),
        )
        .unwrap();
    assert_clean(&mount);
    (tree, store, mount)
}

fn assert_clean(mount: &MountedBundle) {
    assert!(
        mount.lower_faults().is_empty(),
        "{:?}",
        mount.lower_faults()
    );
    assert_eq!(mount.lower_fault_count(), 0);
}

fn layout(tree: &mut UiTree) {
    tree.layout(LayoutPass::new(ViewportMetrics::new([400., 300.])));
}

#[test]
fn flex_cross_alignment_and_spacer() {
    let (mut tree, mut store, mut mount) = mount(
        r#"export component Main(){
    stack(size:100px) {
        col(size:100px, direction:changed ? .rtl : .ltr){
            row(display:.contents){
                frame &leaf(size:20px,self_align_x:.center)
                frame &trailing(size:20px,self_align_x:.end)
                spacer &space()
            }
        }
        row(size:100px){ col(display:.contents){frame &vertical(size:20px,self_align_y:.center)} }
    }
 }"#,
    );
    for rtl in [false, true, false] {
        let path = store.path("changed");
        let _ = store.set(path, rtl.into());
        mount.flush(&mut tree, &mut store).unwrap();
        assert_clean(&mount);
        layout(&mut tree);
        let rect = |name| tree.local_bounds(mount.named_node(name).unwrap()).unwrap();
        assert_eq!(rect("leaf").x, 40.);
        assert_eq!(rect("trailing").x, if rtl { 0. } else { 80. });
        assert_eq!(rect("vertical").y, 40.);
        assert_eq!(rect("space").height, 60.);
    }
}

#[test]
fn ratio_derived_axes_publish_query_extents() {
    for (size, axis, test) in [
        ("w:120px,h:.auto", "block", "container.h >= 60px"),
        ("w:.auto,h:60px", "inline", "container.w >= 120px"),
    ] {
        let (mut tree, _, mount) = mount(&format!(
            "export component Main(){{ col &host({size},aspect_ratio:2.0) @container(axis:.{axis}) {{ frame &leaf(size:20px){{when {test} {{w:40px}}}} }} }}"
        ));
        layout(&mut tree);
        assert_eq!(
            tree.container_query_extents(mount.named_node("host").unwrap()),
            [Some(120.), Some(60.)]
        );
        assert_eq!(
            tree.bounds(mount.named_node("leaf").unwrap())
                .unwrap()
                .width,
            40.
        );
    }
}

#[test]
fn contents_requires_a_static_declaration() {
    for (guard, code) in [
        ("when container.w >= 60px", "E205"),
        ("@when(container.w >= 60px)", "E108"),
    ] {
        let src = format!(
            "@fret(1)\nexport component Main(){{ row(w:120px,h:60px) @container(axis:.inline) {{ col {{ {guard} {{display:.contents}} frame(size:20px) }} }} }}"
        );
        assert!(
            matches!(FretBundle::compile_single_module(&src),Err(fret_data::runtime::BundleError::Compile(diags)) if diags.iter().any(|d|d.code == code))
        );
    }
}

#[test]
fn percentage_extrema_use_the_live_parent_basis() {
    let (mut tree, mut store, mut mount) = mount(
        "export component Main(){ col(w:changed ? 320px : 180px,h:60px) { row &a(w:min(120dp,50%),h:10px); row &b(w:max(120dp,50%),h:10px) } }",
    );
    for (flag, expected) in [
        (false, [90., 120.]),
        (true, [120., 160.]),
        (false, [90., 120.]),
    ] {
        let path = store.path("changed");
        let _ = store.set(path, flag.into());
        mount.flush(&mut tree, &mut store).unwrap();
        assert_clean(&mount);
        layout(&mut tree);
        assert_eq!(
            ["a", "b"].map(|name| tree.bounds(mount.named_node(name).unwrap()).unwrap().width),
            expected
        );
    }
}

fn typography(body: &str) {
    let (mut tree, mut store, mut mount) = mount(body);
    let leaf = mount.named_node("leaf").unwrap();
    for (flag, size, weight) in [(false, 12., 400.), (true, 24., 700.)] {
        let changed = store.path("changed");
        let _ = store.set(changed, flag.into());
        mount.flush(&mut tree, &mut store).unwrap();
        assert_clean(&mount);
        let mut seen = false;
        let mut measure = |node, _: &NodeKind, style: ResolvedTextStyle<'_>, _, _| {
            if node == leaf {
                seen = true;
                assert_eq!(style.font_size, size);
                assert_eq!(style.font_weight, FontWeight::new(weight));
                assert_eq!(style.tabular_nums, flag);
                assert_eq!(style.letter_spacing, if flag { 1. } else { 0. });
            }
            Size {
                width: size,
                height: size,
            }
        };
        tree.layout(LayoutPass::new(ViewportMetrics::new([400., 300.])).with_measure(&mut measure));
        assert!(seen);
    }
}

#[test]
fn sparse_dynamic_text_style_uses_canonical_metric_ordinals() {
    typography(
        r#"export component Main(){ text &leaf("leaf",text_style:{font_weight:changed ? 700 : 400, font_size:changed ? 24px : 12px, letter_spacing:changed ? 1px : 0px, font_numeric:changed ? .tabular : .proportional}) }"#,
    );
}

#[test]
fn text_style_ternary_reads_the_selected_token() {
    typography(
        r#"tokens TypeTokens as ty { h1: TextStyle = {font_weight:700,font_size:24px,letter_spacing:1px,font_numeric:.tabular}; body: TextStyle = {font_size:12px,font_weight:400} }
export component Main(){ text &leaf("leaf",text_style:changed ? $ty.h1 : $ty.body) }"#,
    );
}

const CONTAINERS: [&str; 7] = [
    "row",
    "col",
    "flow",
    "grid",
    "frame",
    "stack",
    "scroll_view",
];
const LENGTHS: [&str; 9] = [
    "20px",
    "20dp",
    "2rem",
    "10vw",
    "10vh",
    "10%",
    "100vh - 24dp",
    "100% - 12px",
    "2rem + 8dp",
];
const SIZES: [&str; 13] = [
    ".fit",
    ".auto",
    "2fr",
    "clamp(12dp, 50%, 140px)",
    "clamp(12dp, 50%, .unbounded)",
    "clamp(12dp, .fit, 40px)",
    "clamp(12dp, .fit, 1fr)",
    "clamp(12dp, .fit, .unbounded)",
    "clamp(12dp, 1fr, 140px)",
    "clamp(12dp, 1fr, .unbounded)",
    "clamp(12dp, 1fr, 2rem + 8dp)",
    "clamp(12dp, .fit, 2rem + 8dp)",
    "clamp(12dp, 50%, 2rem + 8dp)",
];

// One package per property/value. Independent, co-located parents keep the
// percentage basis constant and make every delivery route see the same inputs.
fn scene(prop: &str, expr: &str) -> String {
    use std::fmt::Write;
    let mut source = format!(
        "skin Rule {{ {prop}: {expr} }}\nexport component Main() {{ stack(size:400px) {{\n"
    );
    for tag in CONTAINERS {
        let extra = match tag {
            "grid" => ",cols:[1fr],rows:[1fr]",
            "flow" => ",dir:.row",
            "scroll_view" => ",axis:.y",
            _ => "",
        };
        for (form, attr, guard) in [
            ("literal", format!("{prop}:{expr}"), String::new()),
            (
                "live",
                format!("{prop}: changed ? {expr} : 6px"),
                String::new(),
            ),
            ("skin", "skin:Rule".to_owned(), String::new()),
            (
                "guard",
                format!("{prop}:6px"),
                format!("when changed {{ {prop}:{expr} }}"),
            ),
        ] {
            let name = format!("{tag}_{form}");
            if matches!(prop, "pad" | "gap") {
                writeln!(
                    source,
                    "{tag} &{name}(size:400px{extra},{attr}) {{ {guard} frame(size:8px) }}"
                )
                .unwrap();
            } else {
                let other = match prop {
                    "w" => ",h:20px",
                    "h" => ",w:20px",
                    "margin" => ",size:8px",
                    _ => "",
                };
                writeln!(source,"{tag}(size:400px{extra}) {{ frame &{name}({attr}{other}) {{ {guard} row(size:8px) }} }}").unwrap();
            }
        }
    }
    source.push_str("} }");
    source
}

fn expected(
    expr: &str,
    view: ViewportMetrics,
    density: f32,
    style: &mut fret_core::NodeStyle,
) -> (AxisSizing, f32) {
    use AxisSizing as A;
    use Length::*;
    let [w, h] = view.size();
    let rem = view.root_font_size();
    let min = Px(12. * density);
    // Re-intern the expected terms in a snapshot. A mismatched or missing
    // program receives a different ID, even if its current pixels coincide.
    let mut sum = |terms: [Length; 2]| style.linear_length(terms).unwrap();
    match expr {
        "6px" => (A::Length(Px(6.)), 6.),
        "20px" => (A::Length(Px(20.)), 20.),
        "20dp" => (A::Length(Px(20. * density)), 20. * density),
        "2rem" => (A::Length(Rem(2.)), 2. * rem),
        "10vw" => (A::Length(Vw(10.)), w / 10.),
        "10vh" => (A::Length(Vh(10.)), h / 10.),
        "10%" => (A::Length(Percent(10.)), 40.),
        "100vh - 24dp" => (
            A::Length(sum([Px(-24. * density), Vh(100.)])),
            h - 24. * density,
        ),
        "100% - 12px" => (A::Length(sum([Px(-12.), Percent(100.)])), 388.),
        "2rem + 8dp" => (
            A::Length(sum([Px(8. * density), Rem(2.)])),
            2. * rem + 8. * density,
        ),
        ".fit" => (A::Fit, 8.),
        ".auto" => (A::Auto, 8.),
        "2fr" => (A::Fr(2.), 400.),
        "clamp(12dp, 50%, 140px)" => (
            A::Clamp {
                min,
                value: Percent(50.),
                max: Some(Px(140.)),
            },
            140.,
        ),
        "clamp(12dp, 50%, .unbounded)" => (
            A::Clamp {
                min,
                value: Percent(50.),
                max: None,
            },
            200.,
        ),
        "clamp(12dp, .fit, 40px)" => (
            A::BoundedFit {
                min,
                max: Some(Px(40.)),
            },
            12. * density,
        ),
        "clamp(12dp, .fit, 1fr)" => (A::ShrinkableFit { min }, 12. * density),
        "clamp(12dp, .fit, .unbounded)" => (A::BoundedFit { min, max: None }, 12. * density),
        "clamp(12dp, 1fr, 140px)" => (
            A::ClampFr {
                min,
                fr: 1.,
                max: Some(Px(140.)),
            },
            140.,
        ),
        "clamp(12dp, 1fr, .unbounded)" => (
            A::ClampFr {
                min,
                fr: 1.,
                max: None,
            },
            400.,
        ),
        "clamp(12dp, 1fr, 2rem + 8dp)" => (
            A::ClampFr {
                min,
                fr: 1.,
                max: Some(sum([Px(8. * density), Rem(2.)])),
            },
            2. * rem + 8. * density,
        ),
        "clamp(12dp, .fit, 2rem + 8dp)" => (
            A::BoundedFit {
                min,
                max: Some(sum([Px(8. * density), Rem(2.)])),
            },
            12. * density,
        ),
        "clamp(12dp, 50%, 2rem + 8dp)" => (
            A::Clamp {
                min,
                value: Percent(50.),
                max: Some(sum([Px(8. * density), Rem(2.)])),
            },
            2. * rem + 8. * density,
        ),
        _ => unreachable!(),
    }
}

fn check_matrix(prop: &str, expr: &str) {
    let (mut tree, mut store, mut mount) = mount(&scene(prop, expr));
    let changed = store.path("changed");
    for (flag, viewport, scale, density) in [
        (false, [400., 160.], 1., 1.),
        (true, [400., 160.], 1., 1.),
        (true, [600., 200.], 1., 1.),
        (true, [600., 200.], 2., 1.),
        (true, [600., 200.], 2., 1.5),
        (false, [400., 160.], 1., 1.),
    ] {
        let _ = store.set(changed, flag.into());
        let env = fret_data::SurfaceEnvironment::new(ViewportMetrics::new(viewport), 1., 1.)
            .with_font_scale(scale)
            .with_hud_scale(density);
        mount.set_surface_environment(env);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_clean(&mount);
        tree.layout(LayoutPass::new(env.viewport));
        for tag in CONTAINERS {
            for form in ["literal", "live", "skin", "guard"] {
                let name = format!("{tag}_{form}");
                let id = mount.named_node(&name).unwrap();
                let desc = format!("{name} {prop}:{expr} {flag} {viewport:?} {scale} {density}");
                let active = flag || matches!(form, "literal" | "skin");
                let value = if active { expr } else { "6px" };
                let mut style = tree.style(id).unwrap();
                let (axis, px) = expected(value, env.viewport, density, &mut style);
                let bounds = tree.bounds(id).unwrap();
                match prop {
                    "pad" => {
                        let boxes = tree.box_model(id).unwrap();
                        assert_eq!(
                            [
                                boxes.content().x - boxes.border().x,
                                boxes.content().y - boxes.border().y
                            ],
                            [px; 2],
                            "{desc}"
                        );
                    }
                    "margin" => {
                        let boxes = tree.box_model(id).unwrap();
                        assert_eq!(
                            [
                                boxes.border().x - boxes.margin().x,
                                boxes.border().y - boxes.margin().y
                            ],
                            [px; 2],
                            "{desc}"
                        );
                    }
                    "gap" => assert_eq!(tree.effective_layout_gap(id), Some([px; 2]), "{desc}"),
                    _ => {
                        for (key, actual, extent) in
                            [("w", style.w, bounds.width), ("h", style.h, bounds.height)]
                        {
                            if prop != key && prop != "size" {
                                continue;
                            }
                            assert_eq!(actual, Some(axis), "{desc} {key}");
                            assert_eq!(extent, px, "{desc} {key}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn lengths_by_property_delivery_and_topology() {
    for expr in LENGTHS {
        for prop in ["w", "h", "size"] {
            check_matrix(prop, expr);
        }
    }
}

#[test]
fn spacing_by_property_delivery_and_topology() {
    for expr in LENGTHS {
        for prop in ["pad", "gap", "margin"] {
            check_matrix(prop, expr);
        }
    }
}

#[test]
fn sizes_by_property_delivery_and_topology() {
    for expr in SIZES {
        for prop in ["w", "h", "size"] {
            check_matrix(prop, expr);
        }
    }
}

#[test]
fn scrolling_tracks_viewport_and_font_dependent_content() {
    let (mut tree, mut store, mut mount) = mount(
        r#"export component Main(){
 scroll_view &port(axis:.y,w:200px,h:100vh - 24dp){
 frame &content(w:100% - 12px,h:changed ? 20rem + 8dp : 16rem + 8dp)
 }
 }"#,
    );
    let [port, content] = ["port", "content"].map(|name| mount.named_node(name).unwrap());
    let input = store.path("changed");
    for (changed, height, scale) in [
        (false, 180., 1.),
        (true, 180., 1.),
        (true, 400., 1.),
        (true, 400., 2.),
        (false, 180., 1.),
    ] {
        let _ = store.set(input, changed.into());
        let env = fret_data::SurfaceEnvironment::new(ViewportMetrics::new([400., height]), 1., 1.)
            .with_font_scale(scale);
        mount.set_surface_environment(env);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_clean(&mount);
        tree.layout(LayoutPass::new(env.viewport));
        let extent = if changed { 20. } else { 16. } * env.viewport.root_font_size() + 8.;
        assert_eq!(tree.bounds(port).unwrap().height, height - 24.);
        let rect = tree.bounds(content).unwrap();
        assert_eq!([rect.width, rect.height], [188., extent]);
        assert_eq!(
            tree.scroll_limit(port),
            [0., (extent - height + 24.).max(0.)]
        );
    }
    let allocations = allocation_counter::measure(|| {
        for _ in 0..8 {
            mount.flush(&mut tree, &mut store).unwrap();
            assert_clean(&mount);
            tree.layout(LayoutPass::new(ViewportMetrics::new([400., 180.])));
        }
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    assert_eq!(allocations.bytes_total, 0, "{allocations:?}");
}

#[test]
fn bare_fit_tracks_use_max_content_on_both_sides() {
    use fret_core::layout::{GridMax, GridMin, GridTrack, TrackSize};
    let (mut tree, _, mount) = mount(
        "export component Main(){ grid &table(cols:[.fit,1fr],rows:[.fit],size:100px){frame(size:30px); frame &next(size:20px)} }",
    );
    layout(&mut tree);
    let style = tree.style(mount.named_node("table").unwrap()).unwrap();
    for track in [
        &style.grid_template_columns[0],
        &style.grid_template_rows[0],
    ] {
        assert_eq!(
            *track,
            GridTrack::Single(TrackSize::new(GridMin::MaxContent, GridMax::MaxContent))
        );
    }
    assert_eq!(
        tree.local_bounds(mount.named_node("next").unwrap())
            .unwrap()
            .x,
        30.
    );
}

#[test]
fn flow_spacers_follow_the_effective_axis_through_nested_contents() {
    for rule in [
        "when changed { dir:.col }",
        "when container.w >= 100px { dir:.col }",
    ] {
        let (mut tree, mut store, mut mount) = mount(&format!(
            "export component Main(){{ frame(w:100vw,h:120px) @container(axis:.inline) {{ flow(size:100px,dir:.row){{ {rule} col(display:.contents){{row(display:.contents){{spacer &space}}}} }} }} }}"
        ));
        let id = mount.named_node("space").unwrap();
        for flag in [false, true, false] {
            let input = store.path("changed");
            let _ = store.set(input, flag.into());
            let view = ViewportMetrics::new([if flag { 140. } else { 80. }, 180.]);
            for _ in 0..2 {
                mount.flush(&mut tree, &mut store).unwrap();
                assert_clean(&mount);
                tree.layout(LayoutPass::new(view));
            }
            let rect = tree.bounds(id).unwrap();
            assert_eq!(
                [rect.width, rect.height],
                if flag { [0., 100.] } else { [100., 0.] },
                "{rule}"
            );
        }
    }
}

#[test]
fn ratio_percentages_reach_numeric_paint_and_transform_slots() {
    let (tree, _, mount) = mount(
        r#"export component Main() {
        row &panel(opacity: 50%, corner_smoothing: 25%, transform: { pivot: [50%, 25%] }) {
            text &caption("abcd", visible_ratio: 50%)
            sprite &meter(radial_fill: 50%)
        }
    }"#,
    );
    let node = |name| mount.named_node(name).unwrap();
    assert_eq!(tree.style(node("panel")).unwrap().opacity, 0.5);
    assert_eq!(
        tree.style(node("panel")).unwrap().corner_smoothing,
        Some(0.25)
    );
    assert_eq!(tree.transform(node("panel")).unwrap().origin, [0.5, 0.25]);
    assert_eq!(
        tree.text_style(node("caption")).unwrap().reveal,
        fret_core::text::RevealLimit::Ratio(0.5)
    );
    assert_eq!(
        tree.sprite_radial_fill(node("meter")).unwrap().amount(),
        0.5
    );
}

#[test]
fn runtime_binding_matrix_respects_source_nullability() {
    use fret_core::text::RevealLimit;
    use fret_loader::{
        NULLABLE_TYPE_BIT, TY_BOOL_ID, TY_NULL_LITERAL, TY_NUMBER_ID, schema::BuiltinProp,
    };
    for (prop, nullable) in [
        (BuiltinProp::Opacity, false),
        (BuiltinProp::VisibleRatio, true),
    ] {
        for (ty, valid) in [
            (TY_NUMBER_ID, true),
            (TY_NUMBER_ID | NULLABLE_TYPE_BIT, nullable),
            (TY_NULL_LITERAL, nullable),
            (TY_BOOL_ID, false),
            (TY_BOOL_ID | NULLABLE_TYPE_BIT, false),
        ] {
            assert_eq!(
                prop.accepts_binding("text", None, ty, &[]),
                valid,
                "{prop:?} {ty}"
            );
        }
    }
    let (tree, _, mounted) = mount(
        r#"export component Main() {
        text &base("abc", opacity: 0.5, visible_ratio: 0.5)
        text &optional("abc", visible_ratio: changed ? null : 0.25)
        text &empty("abc", visible_ratio: null)
    }"#,
    );
    let node = |name| mounted.named_node(name).unwrap();
    let reveal = |name| {
        tree.text_style(node(name))
            .map_or(RevealLimit::All, |style| style.reveal)
    };
    assert_eq!(tree.style(node("base")).unwrap().opacity, 0.5);
    assert_eq!(reveal("base"), RevealLimit::Ratio(0.5));
    assert_eq!(reveal("optional"), RevealLimit::Ratio(0.25));
    assert_eq!(reveal("empty"), RevealLimit::All);
}

#[test]
fn nullable_bindings_and_reveal_cascade_are_fault_free() {
    use fret_core::text::RevealLimit;
    let (mut tree, mut store, mut mount) = mount(
        r#"export component Main() {
            col {
                text &label("abcd", visible_chars: 1) { when changed { visible_ratio: 0.75 } }
                text &temporary("abcd") { when changed { visible_chars: 2 } }
                text &nullable("abcd", visible_ratio: changed ? 0.5 : null)
            }
        }"#,
    );
    let path = store.path("changed");
    for changed in [false, true, false] {
        let _ = store.set(path, changed.into());
        mount.flush(&mut tree, &mut store).unwrap();
        assert_clean(&mount);
        let reveal = |name| {
            tree.text_style(mount.named_node(name).unwrap())
                .map_or(RevealLimit::All, |style| style.reveal)
        };
        assert_eq!(
            reveal("label"),
            if changed {
                RevealLimit::Ratio(0.75)
            } else {
                RevealLimit::Chars(1)
            }
        );
        assert_eq!(
            reveal("temporary"),
            if changed {
                RevealLimit::Chars(2)
            } else {
                RevealLimit::All
            }
        );
        assert_eq!(
            reveal("nullable"),
            if changed {
                RevealLimit::Ratio(0.5)
            } else {
                RevealLimit::All
            }
        );
    }
}

#[test]
fn scalar_math_is_lazy_allocation_free_and_reports_domain_faults() {
    use fret_data::{UiValue, expr::EvalFault, runtime::LowerFaultKind};
    let (mut tree, mut store, mut mount) = mount(
        r#"
        export component Main() {
            row &meter(opacity: changed ? hypot(sqrt(amount), 4) / 10.0 : 0.5)
        }
    "#,
    );
    let id = mount.named_node("meter").unwrap();
    assert_eq!(tree.style(id).unwrap().opacity, 0.5);
    let changed = store.path("changed");
    let amount = store.path("amount");
    assert!(store.set(changed, true.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mount.lower_fault_count(), 1);
    let fault = &mount.lower_faults()[0];
    assert_eq!(fault.node(), id);
    assert_eq!(fault.property(), "opacity");
    assert_eq!(
        fault.kind(),
        LowerFaultKind::Vm(EvalFault::ArithmeticDomain)
    );
    mount.clear_lower_faults();
    let mut update = |n, expected| {
        assert!(store.set(amount, UiValue::F64(n)));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_clean(&mount);
        assert_eq!(tree.style(id).unwrap().opacity, expected);
    };
    update(9.0, 0.5);
    update(0.0, 0.4);
    let stats = allocation_counter::measure(|| {
        for _ in 0..64 {
            update(9.0, 0.5);
            update(0.0, 0.4);
        }
    });
    assert_eq!(stats.bytes_total, 0, "{stats:?}");
}

#[test]
fn scalar_math_reports_non_finite_inputs_and_results() {
    use fret_data::{SurfaceEnvironment, UiValue, expr::EvalFault, runtime::LowerFaultKind};
    // Store writes reject non-finite numbers. Surface queries supply raw host
    // floats directly to the VM, including signed zero.
    for (expr, white) in [
        ("sqrt($env.sdr_white_scale)", f32::NAN),
        ("sqrt($env.sdr_white_scale)", f32::INFINITY),
        ("hypot($env.sdr_white_scale, 1.0)", f32::NAN),
        ("sqrt($env.sdr_white_scale)", -0.0),
    ] {
        let source = format!("@fret(1)\nexport component Main() {{ row &meter(opacity: {expr}) }}");
        let bundle = FretBundle::compile_single_module(&source).unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut environment = SurfaceEnvironment::new(ViewportMetrics::new([100., 100.]), 1., 1.);
        environment.sdr_white_scale = white;
        let mounted = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_environment(environment),
            )
            .unwrap();
        let id = mounted.named_node("meter").unwrap();
        if white == 0.0 {
            assert_clean(&mounted);
            assert_eq!(tree.style(id).unwrap().opacity, 0.0);
        } else {
            assert_eq!(mounted.lower_fault_count(), 1, "{expr} at {white}");
            let fault = &mounted.lower_faults()[0];
            assert_eq!(fault.node(), id);
            assert_eq!(fault.property(), "opacity");
            assert_eq!(fault.kind(), LowerFaultKind::Vm(EvalFault::NonFinite));
        }
    }
    let (mut tree, mut store, mut mounted) =
        mount("export component Main() { row(opacity: hypot(amount, amount)) }");
    let amount = store.path("amount");
    assert!(store.set(amount, UiValue::F64(f64::MAX)));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mounted.lower_fault_count(), 1);
    assert_eq!(
        mounted.lower_faults()[0].kind(),
        LowerFaultKind::Vm(EvalFault::NonFinite)
    );
}

#[test]
fn division_by_zero_falls_back_and_records_bounded_style_faults() {
    use fret_data::{expr::EvalFault, runtime::LowerFaultKind};
    let (mut tree, mut store, mut mount) =
        mount("export component Main() { row &meter(opacity: 1.0 / (changed ? 0.0 : 2.0)) }");
    let id = mount.named_node("meter").unwrap();
    let path = store.path("changed");
    for count in 1..=65 {
        assert_eq!(tree.style(id).unwrap().opacity, 0.5);
        assert!(store.set(path, true.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.style(id).unwrap().opacity, 1.0);
        assert_eq!(mount.lower_fault_count(), count);
        assert_eq!(mount.lower_faults().len(), (count as usize).min(64));
        assert!(store.set(path, false.into()));
        mount.flush(&mut tree, &mut store).unwrap();
    }
    for fault in mount.lower_faults() {
        assert_eq!(fault.node(), id);
        assert_eq!(fault.property(), "opacity");
        assert_eq!(fault.kind(), LowerFaultKind::Vm(EvalFault::ZeroDivisor));
    }
    mount.clear_lower_faults();
    assert_clean(&mount);
}

#[test]
fn null_reveal_only_clears_its_own_limit_in_either_shaping_mode() {
    use fret_core::text::{RevealLimit, VisibleCharsMode};
    for (name, mode) in [
        ("after_shaping", VisibleCharsMode::AfterShaping),
        ("before_shaping", VisibleCharsMode::BeforeShaping),
    ] {
        let (mut tree, mut store, mut mount) = mount(&format!(
            r#"export component Main() {{ col {{
            text &count("abcd", visible_chars_mode: .{name}, visible_chars: 1, visible_ratio: changed ? 0.75 : null)
            text &fraction("abcd", visible_chars_mode: .{name}, visible_ratio: 0.25, visible_chars: changed ? 3 : null)
        }} }}"#
        ));
        let path = store.path("changed");
        for changed in [false, true, false] {
            let _ = store.set(path, changed.into());
            mount.flush(&mut tree, &mut store).unwrap();
            assert_clean(&mount);
            for (label, expected) in [
                (
                    "count",
                    if changed {
                        RevealLimit::Ratio(0.75)
                    } else {
                        RevealLimit::Chars(1)
                    },
                ),
                (
                    "fraction",
                    if changed {
                        RevealLimit::Chars(3)
                    } else {
                        RevealLimit::Ratio(0.25)
                    },
                ),
            ] {
                let style = tree.text_style(mount.named_node(label).unwrap()).unwrap();
                assert_eq!((style.visible_chars_mode, style.reveal), (mode, expected));
            }
        }
    }
}

#[test]
fn reload_keeps_only_published_faults_and_preserves_history_until_clear() {
    let compile = |opacity: &str, children: &str| {
        FretBundle::compile_single_module(&format!(
            r#"@fret(1)
extern readonly changed: Bool = "changed"
export component Main() {{ row &meter(opacity: {opacity}) {{ {children} }} }}"#
        ))
        .unwrap()
    };
    // Vary the child topology to require full reconciliation instead of a
    // presentation-only reload that skips unchanged declarations.
    let expr = "1.0 / (changed ? 0.0 : 2.0)";
    let failing = compile(expr, "frame(size:1px)");
    let persistent = compile(expr, "frame(size:1px); frame(size:2px)");
    let fixed = compile("0.25", "");
    let mut tree = UiTree::new();
    // Make live and staging node IDs observably different.
    tree.spawn(NodeKind::Box, Default::default());
    let mut store = DataStore::new();
    let paths = [store.path("changed")];
    assert!(store.set(paths[0], true.into()));
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = failing
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let meter = mount.named_node("meter").unwrap();
    assert_eq!(mount.lower_fault_count(), 1);
    for (bundle, count) in [(&persistent, 2), (&fixed, 2), (&failing, 3)] {
        mount
            .reload(bundle, "Main", &mut tree, &mut store, options)
            .unwrap();
        assert_eq!(mount.named_node("meter"), Some(meter));
        assert_eq!(mount.lower_fault_count(), count);
        assert_eq!(mount.lower_faults().len() as u64, count);
        assert!(
            mount
                .lower_faults()
                .iter()
                .all(|fault| fault.node() == meter && tree.kind(fault.node()).is_some())
        );
    }
    let history = mount.lower_faults().to_vec();
    assert!(
        mount
            .reload(&fixed, "Missing", &mut tree, &mut store, options)
            .is_err()
    );
    assert_eq!(mount.lower_faults(), history);
    assert_eq!(mount.lower_fault_count(), 3);
    assert_eq!(tree.style(meter).unwrap().opacity, 1.);
    mount.clear_lower_faults();
    mount
        .reload(&fixed, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_clean(&mount);
    assert_eq!(tree.style(meter).unwrap().opacity, 0.25);
}

#[test]
fn nested_skin_spread_and_plain_query_guards_report_vm_faults() {
    use fret_data::{expr::EvalFault, runtime::LowerFaultKind};
    for (property, source) in [
        (
            "skin",
            r#"skin Base(active: Bool = false) { opacity: active ? 0.5 : 1.0 }
            skin Derived(flag: Bool = false) { ...Base(active: flag) }
            export component Main() { row &meter(skin: Derived(flag: 1.0 / (changed ? 0.0 : 1.0) > 0.0)) }"#,
        ),
        (
            "when",
            r#"export component Main() { col(w:160px,h:100px) @container(axis:.inline) {
            row &meter(w:10px,h:20px) { when 1.0 / (changed ? 0.0 : 1.0) > 0.0 { when container.w > 50px { w:40px } } }
        } }"#,
        ),
    ] {
        let (mut tree, mut store, mut mount) = mount(source);
        let meter = mount.named_node("meter").unwrap();
        let path = store.path("changed");
        layout(&mut tree);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_clean(&mount);
        assert!(store.set(path, true.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        assert_eq!(
            mount.lower_fault_count(),
            1,
            "{property} {:?}",
            mount.lower_faults()
        );
        let fault = &mount.lower_faults()[0];
        assert_eq!(
            (fault.node(), fault.property(), fault.kind()),
            (meter, property, LowerFaultKind::Vm(EvalFault::ZeroDivisor))
        );
        if property == "skin" {
            assert_eq!(tree.style(meter).unwrap().opacity, 1.0);
        } else {
            assert_eq!(tree.local_bounds(meter).unwrap().width, 10.);
        }
        mount.inspect_style(&mut tree, &store, Some(meter)).unwrap();
        assert_eq!(mount.lower_fault_count(), 1, "inspecting {property}");
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.lower_fault_count(), 1, "settling {property}");
        assert!(store.set(path, false.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        assert_eq!(mount.lower_fault_count(), 1, "recovering {property}");
        if property == "when" {
            assert_eq!(tree.local_bounds(meter).unwrap().width, 40.);
        }
    }
}

#[test]
fn native_guard_faults_publish_once_on_cold_mount_and_structural_reload() {
    let compile = |extra: &str| {
        FretBundle::compile_single_module(&format!(
            r#"@fret(1)
extern readonly divisor: Number = "divisor"
export component Main() {{
    col(w:160px,h:100px) @container(axis:.inline) {{
        row &meter(w:10px,h:20px) {{
            when 1.0 / divisor > 0.0 {{ when container.w > 50px {{ w:40px }} }}
        }}
        {extra}
    }}
}}"#
        ))
        .unwrap()
    };
    let mut tree = UiTree::new();
    tree.spawn(NodeKind::Box, Default::default());
    let mut store = DataStore::new();
    let paths = [store.path("divisor")];
    assert!(store.set(paths[0], 0.0.into()));
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = compile("")
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    for (count, extra) in [(1, ""), (2, "frame(size:5px)")] {
        if !extra.is_empty() {
            mount
                .reload(&compile(extra), "Main", &mut tree, &mut store, options)
                .unwrap();
        }
        let meter = mount.named_node("meter").unwrap();
        layout(&mut tree);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            mount.lower_fault_count(),
            count,
            "{:?}",
            mount.lower_faults()
        );
        let fault = mount.lower_faults().last().unwrap();
        assert_eq!((fault.node(), fault.property()), (meter, "when"));
        assert_eq!(tree.local_bounds(meter).unwrap().width, 10.);
    }
}

#[test]
fn missing_environment_defers_length_selection_to_each_layout() {
    let (mut tree, mut store, mut mount) = mount(
        r#"export component Main() {
        col(w:300px, h:300px) {
            frame &row_size(w:min(200dp, 80vw), h:max(24dp, 1.4rem))
            frame &bounded(w:clamp(max(24dp, 1.4rem), .fit, .unbounded), h:10px)
            frame &mixed(w:max(24dp, 1.05rem + 2px), h:10px)
            frame &preferred(w:clamp(20px, 2rem, 50px), h:10px)
            frame &dynamic(w:max(changed ? 60dp : 24dp, 1.4rem), h:10px)
        }
    }"#,
    );
    // Change each layout input independently, without publishing a surface
    // environment or rerunning the VM between layout passes.
    let path = store.path("changed");
    for flag in [false, true, false] {
        let _ = store.set(path, flag.into());
        mount.flush(&mut tree, &mut store).unwrap();
        for (width, font, expected_w, expected_h, mixed, preferred) in [
            (200., 16., 160., 24., 24., 32.),
            (200., 32., 160., 44.8, 35.6, 50.),
            (400., 32., 200., 44.8, 35.6, 50.),
            (400., 16., 200., 24., 24., 32.),
        ] {
            let view = ViewportMetrics::new([width, 320.]).with_root_font_size(font);
            tree.layout(LayoutPass::new(view));
            assert_clean(&mount);
            let rect = |name| tree.local_bounds(mount.named_node(name).unwrap()).unwrap();
            let row = rect("row_size");
            assert_eq!((row.width, row.height), (expected_w, expected_h));
            assert_eq!(rect("bounded").width, expected_h);
            assert_eq!(rect("mixed").width, mixed);
            assert_eq!(rect("preferred").width, preferred);
            assert_eq!(rect("dynamic").width, if flag { 60. } else { expected_h });
        }
    }
}

#[test]
fn missing_environment_still_faults_in_boolean_length_comparisons() {
    use fret_data::{expr::EvalFault, runtime::LowerFaultKind};
    for op in ["<", "<=", ">", ">=", "=="] {
        let (mut tree, mut store, mut mount) = mount(&format!(
            "export component Main() {{ frame(opacity: (changed ? 1rem : 8dp) {op} 24dp ? 0.5 : 1.0) }}"
        ));
        let path = store.path("changed");
        assert!(store.set(path, true.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.lower_fault_count(), 1, "{op}");
        assert_eq!(
            mount.lower_faults()[0].kind(),
            LowerFaultKind::Vm(EvalFault::MissingInput),
            "{op}"
        );
    }
}

#[test]
fn percentage_programs_follow_the_live_basis_in_lengths_and_size_operands() {
    let (mut tree, mut store, mut mount) = mount(
        r#"export component Main() {
        col(w: changed ? 320px : 180px, h: 240px) {
            row(w:100%, h:20px, gap:min(120dp,50%)) { frame(size:10px); frame &spaced(size:10px) }
            row(w:100%, h:20px, pad:min(120dp, 10%)) { frame &padded(size:1px) }
            frame &sum(w:min(120dp,50%) + 10px, h:10px)
            frame &nested(w:max(40px,min(120dp,50%)), h:10px)
            frame &bounded(w:clamp(max(20px,10%), 80%, min(120dp,50%)), h:10px)
            frame &scaled(w:(min(120dp,50%) * 2.0 - 20px) / 2.0, h:10px)
            row(w:100%, h:10px, gap:clamp(max(4px,5%), 25%, min(60px,50%))) { frame(size:5px); frame &clamped(size:5px) }
        }
    }"#,
    );
    let path = store.path("changed");
    for (changed, half, pad, gap) in [
        (false, 90., 18., 45.),
        (true, 120., 32., 60.),
        (false, 90., 18., 45.),
    ] {
        let _ = store.set(path, changed.into());
        mount.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        assert_clean(&mount);
        let rect = |name| tree.local_bounds(mount.named_node(name).unwrap()).unwrap();
        assert_eq!(rect("spaced").x, 10. + half);
        assert_eq!(rect("padded").x, pad);
        assert_eq!(rect("sum").width, half + 10.);
        assert_eq!(rect("nested").width, half);
        assert_eq!(rect("bounded").width, half);
        assert_eq!(rect("scaled").width, half - 10.);
        assert_eq!(rect("clamped").x, 5. + gap);
    }
}

#[test]
fn percentage_programs_cross_component_parameters_without_losing_the_parent_basis() {
    let (mut tree, mut store, mut mount) = mount(
        r#"
        component Meter(space: Length) { row(w:100%, h:20px, gap: space + 2px) { frame(size:5px); frame(size:5px) } }
        export component Main() { col(w:changed ? 320px : 180px,h:60px) { Meter &meter(space:min(120dp,50%)) } }
    "#,
    );
    let path = store.path("changed");
    for (flag, expected) in [(false, 97.), (true, 127.)] {
        let _ = store.set(path, flag.into());
        mount.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        assert_clean(&mount);
        let mut node = mount.named_node("meter").unwrap();
        while let [child] = tree.children(node) {
            node = *child;
        }
        assert_eq!(
            tree.local_bounds(tree.children(node)[1]).unwrap().x,
            expected
        );
    }
}

#[test]
fn oversized_length_programs_report_the_property_that_could_not_be_lowered() {
    use fret_data::runtime::LowerFaultKind;
    // A balanced sum keeps the source nesting shallow. Each leaf has three
    // instructions and each joining addition contributes one more.
    let mut expr = String::from("min(1px,1%)");
    for _ in 0..5 {
        expr = format!("({expr} + {expr})");
    }
    expr.push_str(" + 1px");
    for (prop, kind) in [
        ("gap", LowerFaultKind::InvalidLength),
        ("w", LowerFaultKind::InvalidSize),
    ] {
        let (mut tree, mut store, mut mount) = mount(&format!(
            "export component Main() {{ row &meter({prop}: changed ? ({expr}) : 1px) }}"
        ));
        let path = store.path("changed");
        assert!(store.set(path, true.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.lower_fault_count(), 1);
        let fault = &mount.lower_faults()[0];
        assert_eq!((fault.property(), fault.kind()), (prop, kind));
    }
}

#[test]
fn scalar_clamp_and_border_box_percentages_follow_resize() {
    let (mut tree, mut store, mut mount) = mount(
        r#"
        fn spacing(n: Number) -> Length { clamp(10px, n * 1px, .unbounded) }
        export component Main() {
            col(w: 200px, h: 240px) {
                row &panel(w: 100%, h: changed ? 80px : 40px, radius: 50%, radius_top_start: min(20px, 25%), gap: spacing(3.0), pad_start: clamp(2px, 10%, .unbounded)) {
                    frame(size: 5px)
                    frame &second(size: 5px)
                }
                frame &helper(w: spacing(24.0), h: spacing(1.0))
                text("abc", font_size: 125%, letter_spacing: 1px)
            }
        }"#,
    );
    let panel = mount.named_node("panel").unwrap();
    let changed = store.path("changed");
    for (flag, radius) in [(false, 20.), (true, 40.), (false, 20.)] {
        let _ = store.set(changed, flag.into());
        mount.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        assert_clean(&mount);
        let corners = tree.resolved_corners(panel);
        assert_eq!(corners.top_right, radius);
        assert_eq!(corners.top_left, radius / 2.);
        assert_eq!(
            tree.local_bounds(mount.named_node("second").unwrap())
                .unwrap()
                .x,
            35.
        );
        let helper = tree
            .local_bounds(mount.named_node("helper").unwrap())
            .unwrap();
        assert_eq!((helper.width, helper.height), (24., 10.));
    }
}

#[test]
fn percent_stroke_and_optional_clamp_use_live_values() {
    let (mut tree, mut store, mut mount) = mount(
        r#"
        fn limit(x: Length, ceiling: UpperBound) -> Length { clamp(2px, x, ceiling) }
        export component Main() {
            col(w: 200px, h: 200px) {
                icon &glyph(path: "M0 0L12 12", size: changed ? 40px : 20px, stroke_width: max(1px, 10%))
                frame &bound(w: limit(60px, changed ? .unbounded : 30px), h: 12px)
            }
        }"#,
    );
    let changed = store.path("changed");
    let glyph = mount.named_node("glyph").unwrap();
    let bound = mount.named_node("bound").unwrap();
    for (flag, width) in [(false, 2.), (true, 4.), (false, 2.)] {
        let _ = store.set(changed, flag.into());
        mount.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        assert_clean(&mount);
        let Some(NodeKind::Icon(icon)) = tree.kind(glyph) else {
            panic!("missing icon")
        };
        assert_eq!(
            icon.paths()[0].style(),
            fret_render::IconStyle::Stroke { width }
        );
        assert_eq!(
            tree.local_bounds(bound).unwrap().width,
            if flag { 60. } else { 30. }
        );
    }
}

#[test]
fn typography_percent_programs_resolve_against_root_font_size() {
    typography(
        r#"export component Main(){ text &leaf("leaf", font_size:changed ? 150% : 75%, font_weight:changed ? 700 : 400, letter_spacing:changed ? min(2px, 1px) : 0px, font_numeric:changed ? .tabular : .proportional) }"#,
    );
}

#[test]
fn atomic_axis_clamps_survive_projection_and_reflow() {
    let (mut tree, mut store, mut mount) = mount(
        r#"
        export component Main() {
            col(w: changed ? 300px : 200px, h: 200px) {
                frame &limited(w: clamp(0px, 100%, min(125px, 50%)), h: 20px)
                frame &floor(w: clamp(max(5px, 10%), 1px, .unbounded), h: clamp(max(5px, 10%), 1px, .unbounded))
            }
        }"#,
    );
    let changed = store.path("changed");
    for (flag, cap, floor) in [(false, 100., 20.), (true, 125., 30.), (false, 100., 20.)] {
        let _ = store.set(changed, flag.into());
        mount.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        assert_clean(&mount);
        let rect = |name| tree.local_bounds(mount.named_node(name).unwrap()).unwrap();
        assert_eq!(rect("limited").width, cap);
        assert_eq!((rect("floor").width, rect("floor").height), (floor, 20.));
    }
}

#[test]
fn dynamic_inverted_clamp_uses_its_lower_bound() {
    let (mut tree, mut store, mut mount) = mount(
        r#"export component Main(){ row(w:200px,h:80px,gap:clamp(20px,50%,changed ? 10px : 40px)){ frame(size:5px); frame &after(size:5px) } }"#,
    );
    let path = store.path("changed");
    for (flag, gap) in [(false, 40.), (true, 20.), (false, 40.)] {
        let _ = store.set(path, flag.into());
        mount.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        assert_clean(&mount);
        assert_eq!(
            tree.local_bounds(mount.named_node("after").unwrap())
                .unwrap()
                .x,
            gap + 5.
        );
    }
}

#[test]
fn border_and_visual_percentages_use_current_geometry() {
    let (mut tree, mut store, mut mount) = mount(
        r#"export component Main(){ col(w:changed ? 300px : 200px,h:250px){
        frame &box_node(w:120px,h:100px,border_width:10%,x:50%,outline:{width:10%,color:#fff},drop_shadow:{blur:5%,x:25%,y:10%,color:#fff})
        frame &self_node(w:changed ? 100px : 80px,h:120px,x:50%,outline:{width:10%,color:#fff})
    } }"#,
    );
    let path = store.path("changed");
    for (flag, border, w) in [(false, 20., 80.), (true, 30., 100.), (false, 20., 80.)] {
        let _ = store.set(path, flag.into());
        mount.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        assert_clean(&mount);
        let panel = mount.named_node("box_node").unwrap();
        let own = mount.named_node("self_node").unwrap();
        let style = tree.style(panel).unwrap();
        assert_eq!(style.border_width, border);
        assert_eq!(style.decoration.unwrap().ring_width, 10.);
        assert_eq!(style.drop_shadow.unwrap().offset, [30., 10.]);
        assert_eq!(style.drop_shadow.unwrap().blur, 5.);
        assert_eq!(tree.transform(panel).unwrap().translate[0], 60.);
        assert_eq!(tree.transform(own).unwrap().translate[0], w / 2.);
        assert_eq!(
            tree.style(own).unwrap().decoration.unwrap().ring_width,
            w / 10.
        );
    }
}

#[test]
fn percent_blur_respects_accessibility_and_later_paint() {
    let (mut tree, mut store, mut mount) = mount(
        r#"skin Glass { backdrop_blur: 10% }
    export component Main(){ col { frame &glass(size:80px,skin:Glass); frame &fixed(size:80px,skin:Glass,backdrop_blur:3px) } }"#,
    );
    let mut env = fret_data::SurfaceEnvironment::new(ViewportMetrics::new([400., 300.]), 1., 1.);
    for reduced in [true, false, true, false] {
        env.reduced_transparency = reduced;
        mount.set_surface_environment(env);
        mount.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        assert_clean(&mount);
        for (name, blur) in [("glass", 8.), ("fixed", 3.)] {
            assert_eq!(
                tree.style(mount.named_node(name).unwrap())
                    .unwrap()
                    .backdrop_blur,
                if reduced { 0. } else { blur }
            );
        }
    }
}

#[test]
fn rich_spans_resolve_composite_font_percentages() {
    let (tree, _, mount) = mount(
        r#"export component Main(){ rich_text &caption(rich([span("Hello",font_size:min(20px,50%),letter_spacing:min(2px,0.8px))])) }"#,
    );
    let Some(NodeKind::RichText(text)) = tree.kind(mount.named_node("caption").unwrap()) else {
        panic!("expected rich text")
    };
    assert_eq!(text.spans()[0].size(), Some(8.));
    assert_eq!(text.spans()[0].letter_spacing(), Some(0.8));
    assert_clean(&mount);
}

#[test]
fn changing_percent_radius_is_allocation_and_layout_free() {
    let (mut tree, mut store, mut mount) =
        mount(r#"export component Main() { frame &card(size:80px,radius:changed ? 25% : 50%) }"#);
    let id = mount.named_node("card").unwrap();
    let path = store.path("changed");
    layout(&mut tree);
    let mut update = |flag: bool| {
        assert!(store.set(path, flag.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_clean(&mount);
        assert!(!tree.node_layout_pending(id));
        assert_eq!(
            tree.resolved_corners(id).top_left,
            if flag { 20. } else { 40. }
        );
    };
    update(true);
    update(false);
    let stats = allocation_counter::measure(|| {
        for _ in 0..16 {
            update(true);
            update(false);
        }
    });
    assert_eq!(stats.bytes_total, 0, "{stats:?}");
}

#[test]
fn zero_coercions_and_size_atoms_reach_layout_without_faults() {
    let (mut tree, _, mount) = mount(
        r#"
        fn id<T>(x:T) -> T = x
        fn cap(x: UpperBound = 0) -> Length = clamp(0px,20px,x)
        fn widen(x:Length) -> Size = x
        export component Main() {
            col(w:200px,h:200px) {
                frame &defaulted(w:cap(),h:1px)
                frame &generic(w:cap(id::<UpperBound>(0)),h:1px)
                frame &plus(w:0 + 1dp,h:1dp + 0)
                frame &lesser(w:min(0,1dp),h:min(1dp,0))
                frame &bounded(w:clamp(1dp,widen(5dp),10dp),h:1px)
                frame &fit(w:clamp(10px,.fit,1fr),h:1px)
                frame &flex(w:clamp(10px,1fr,60px),h:1px)
                frame &called_fit(w:clamp(10px,.fit,fr(1)),h:1px)
                frame &called_flex(w:clamp(10px,fr(1),60px),h:1px)
            }
        }"#,
    );
    layout(&mut tree);
    assert_clean(&mount);
    for (name, width) in [
        ("defaulted", 0.),
        ("generic", 0.),
        ("plus", 1.),
        ("lesser", 0.),
        ("bounded", 5.),
        ("fit", 10.),
        ("flex", 60.),
        ("called_fit", 10.),
        ("called_flex", 60.),
    ] {
        assert_eq!(
            tree.local_bounds(mount.named_node(name).unwrap())
                .unwrap()
                .width,
            width,
            "{name}"
        );
    }
}

#[test]
fn nested_scalar_clamps_cross_component_axes() {
    let (mut tree, mut store, mut mount) = mount(
        r#"component Child(v:Length){ frame(w:clamp(0dp,clamp(4dp,v,64dp),96dp),h:20dp) }
    export component Main(){ col { Child &card(v:changed ? 90dp : 2dp) } }"#,
    );
    let path = store.path("changed");
    for (flag, width) in [(false, 4.), (true, 64.), (false, 4.)] {
        let _ = store.set(path, flag.into());
        mount.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        assert_clean(&mount);
        assert_eq!(
            tree.local_bounds(mount.named_node("card").unwrap())
                .unwrap()
                .width,
            width
        );
    }
}
#[test]
fn non_square_offsets_update_without_layout() {
    let (mut tree, mut store, mut mount) = mount(
        r#"export component Main(){frame &card(w:120px,h:40px,x:changed ? 25% : 50%,y:changed ? 50% : 25%,drop_shadow:{x:changed ? 25% : 50%, y:changed ? 50% : 25%,blur:2px,color:#fff},box_shadow:{offset_x:changed ? 25% : 50%,offset_y:changed ? 50% : 25%, color:#fff})}"#,
    );
    let path = store.path("changed");
    let id = mount.named_node("card").unwrap();
    layout(&mut tree);
    for (flag, offset) in [(false, [60., 10.]), (true, [30., 20.]), (false, [60., 10.])] {
        let _ = store.set(path, flag.into());
        mount.flush(&mut tree, &mut store).unwrap();
        assert_clean(&mount);
        assert!(!tree.node_layout_pending(id));
        assert_eq!(tree.transform(id).unwrap().translate[..2], offset);
        let style = tree.style(id).unwrap();
        assert_eq!(style.drop_shadow.unwrap().offset, offset);
        assert_eq!(style.decoration.unwrap().shadows[0].offset(), offset);
    }
}
#[test]
fn uniform_border_survives_physical_and_logical_overrides() {
    for edge in ["left", "start", "end"] {
        let (mut tree, mut store, mut mount) = mount(&format!(
            "export component Main(){{ col(w:changed ? 300px : 200px,h:200px,direction:changed ? .rtl : .ltr){{frame &card(size:80px,border_width:10%,border_{edge}_width:2px,border_color:#fff){{frame &inner(size:2px)}} }} }}"
        ));
        let path = store.path("changed");
        let id = mount.named_node("card").unwrap();
        for (flag, width) in [(false, 20.), (true, 30.), (false, 20.)] {
            let _ = store.set(path, flag.into());
            mount.flush(&mut tree, &mut store).unwrap();
            layout(&mut tree);
            assert_clean(&mount);
            assert_eq!(tree.style(id).unwrap().border_width, width);
            let inner = tree
                .local_bounds(mount.named_node("inner").unwrap())
                .unwrap();
            assert_eq!(inner.y, width);
            let mut list = fret_render::DrawList::new();
            fret_core::paint::extract_draw_list(
                &tree,
                mount.root(),
                &mut fret_core::text::TextLayoutCache::new(),
                &mut fret_core::paint::PaintCache::new(),
                1.0,
                &mut list,
            );
            let painted: Vec<_> = list
                .commands()
                .iter()
                .filter_map(|cmd| match cmd {
                    fret_render::DrawCmd::SdfQuad { border_width, .. }
                        if border_width.0[2] != 0. =>
                    {
                        Some(border_width.0)
                    }
                    _ => None,
                })
                .collect();
            let left = edge == "left" || (edge == "start") != flag;
            let expected = if left {
                [2., width, width, width]
            } else {
                [width, 2., width, width]
            };
            assert_eq!(painted, [expected], "{edge} rtl={flag}");
        }
    }
}
#[test]
fn warmed_relative_programs_allocate_nothing() {
    for props in [
        "radius:changed ? min(20px,50%) : 25%",
        "radius:changed ? min(20px,max(5px,50%) + 1px) : 0px",
        "radius:changed ? min(20px,max(5px,min(30px,max(3px,min(40px,max(2px,min(50px,max(1px,50%))))))) + 1px) : 0px",
        "radius:changed ? min(20px,max(5px,50%) + 1px) : 25%,x:10%,y:20%,filter_blur:10%,backdrop_blur:15%",
        "radius:changed ? min(20px,max(5px,50%) + 1px) : 25%,pad:min(10px,20%)",
        "radius:changed ? 25% : 50%,x:10%",
        "box_shadow:{offset_x:changed ? 25% : 50%,offset_y:10%,color:#fff}",
        "pad:min(10px,20%),radius:changed ? min(20px,50%) : 25%",
    ] {
        let (mut tree, mut store, mut mount) = mount(&format!(
            "export component Main() {{ frame &card(size:80px,{props}) }}"
        ));
        let path = store.path("changed");
        let id = mount.named_node("card").unwrap();
        layout(&mut tree);
        let mut update = |flag: bool| {
            assert!(store.set(path, flag.into()));
            mount.flush(&mut tree, &mut store).unwrap();
            assert_clean(&mount);
            assert!(!tree.node_layout_pending(id));
        };
        update(true);
        update(false);
        let stats = allocation_counter::measure(|| {
            for _ in 0..16 {
                update(true);
                update(false);
            }
        });
        assert_eq!(stats.bytes_total, 0, "{props}: {stats:?}");
    }
}

#[test]
fn theme_only_changes_reproject_selected_style_handles() {
    for child in [
        "text(\"a\",text_style:b ? $ty.h1 : $ty.body)",
        "Label(s:b ? $ty.h1 : $ty.body)",
        "Bridge(s:b ? $ty.h1 : $ty.body)",
    ] {
        let (mut tree, mut store, mut mount) = mount(&format!(
            r#"
            tokens TypeTokens as ty {{ h1:TextStyle={{font_size:24px}}; body:TextStyle={{font_size:12px}} }}
            theme big for TypeTokens {{ h1={{font_size:36px}}; body={{font_size:20px}} }}
            type Style = TextStyle
            component Bridge(s:Style) {{ Label(s:s) }}
            component Label(s:Style) {{ let alias=s; text("a",text_style:alias) }}
            export component Main(b:Bool=false){{col @theme(apply:changed ? big : TypeTokens){{ {child} }} }}"#
        ));
        let path = store.path("changed");
        for (flag, expected) in [(false, 12.), (true, 20.), (false, 12.)] {
            let _ = store.set(path, flag.into());
            mount.flush(&mut tree, &mut store).unwrap();
            assert_clean(&mount);
            let mut seen = false;
            let mut measure = |_, kind: &NodeKind, style: ResolvedTextStyle<'_>, _, _| {
                if matches!(kind, NodeKind::Text(_)) {
                    seen = true;
                    assert_eq!(style.font_size, expected, "{child}");
                }
                Size {
                    width: expected,
                    height: expected,
                }
            };
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([400., 300.])).with_measure(&mut measure),
            );
            assert!(seen, "{child}");
        }
    }
}

#[test]
fn inset_literals_spreads_and_aliases_share_ordinals() {
    for value in ["{top:8dp}", "p", "{...p}", "{...p,start:0dp}"] {
        let (mut tree, _, mount) = mount(&format!(
            "export component Main() {{ let p={{top:8dp}}; row(pad:{value},size:80dp) {{ frame &leaf(size:1dp) }} }}"
        ));
        layout(&mut tree);
        assert_clean(&mount);
        let rect = tree
            .local_bounds(mount.named_node("leaf").unwrap())
            .unwrap();
        assert_eq!([rect.x, rect.y], [0., 8.], "{value}");
    }
}

#[test]
fn inset_spread_segments_override_canonical_edges_in_order() {
    for (value, start, end) in [
        ("{ ...base, start: 8dp }", 8., 0.),
        ("derived", 3., 3.),
        ("{ ...derived, right: 7dp }", 3., 7.),
        ("{ ...aliased }", 6., 0.),
        ("{ ...axis, left: 7dp }", 7., 3.),
        ("{ ...base, x: 2dp }", 2., 2.),
        ("{ ...base, left: 9dp, right: 5dp }", 9., 5.),
        ("{ start: 2dp, ...axis, ...base, right: 6dp }", 4., 6.),
        ("{ ...base, ...axis, end: 8dp, x: 7dp }", 7., 8.),
        ("{ start: 1dp, ...axis, start: 9dp }", 9., 3.),
    ] {
        let (mut tree, _, mount) = mount(&format!(
            "export component Main() {{ let base = {{ start: 4dp }}; let axis = {{ x: 3dp }}; let derived = {{ ...base, ...axis }}; let aliased = {{ ...base, left: 6dp }}; row(pad: {value}, size: 80dp) {{ frame &leaf(w: .fill, h: 1dp) }} }}"
        ));
        layout(&mut tree);
        assert_clean(&mount);
        let rect = tree
            .local_bounds(mount.named_node("leaf").unwrap())
            .unwrap();
        assert_eq!([rect.x, rect.width], [start, 80. - start - end], "{value}");
    }
}

#[test]
fn structural_style_parameter_remains_a_record() {
    let (mut tree, _, mount) = mount(
        r#"
        component Label(s:TextStyle) { text("a",text_style:s) }
        export component Main(){ Label(s:{font_size:18px}) }"#,
    );
    let mut seen = false;
    let mut measure = |_, kind: &NodeKind, style: ResolvedTextStyle<'_>, _, _| {
        if matches!(kind, NodeKind::Text(_)) {
            seen = true;
            assert_eq!(style.font_size, 18.);
        }
        Size {
            width: 18.,
            height: 18.,
        }
    };
    tree.layout(LayoutPass::new(ViewportMetrics::new([400., 300.])).with_measure(&mut measure));
    assert!(seen);
    assert_clean(&mount);
}

#[test]
fn selected_styles_follow_token_reload_without_reselecting() {
    for consumer in [
        r#"text("a",text_style:changed ? $ty.h1 : $ty.body)"#,
        "Label(s:changed ? $ty.h1 : $ty.body)",
    ] {
        let source = |size| {
            format!(
                r#"
            tokens TypeTokens as ty {{ h1:TextStyle={{font_size:24px}}; body:TextStyle={{font_size:{size}px}} }}
            component Label(s:TextStyle) {{ text("a",text_style:s) }}
            export component Main() {{ {consumer} }}"#
            )
        };
        let (mut tree, mut store, mut mounted) = mount(&source(12));
        layout(&mut tree);
        let paths = [store.path("changed")];
        let options = BundleMountOptions::default().with_extern_paths(&paths);
        let next = FretBundle::compile_single_module(&format!(
            r#"@fret(1)
extern readonly changed: Bool = "changed"
{}"#,
            source(19)
        ))
        .unwrap();
        mounted
            .reload(&next, "Main", &mut tree, &mut store, options)
            .unwrap();
        mounted.flush(&mut tree, &mut store).unwrap();
        assert_clean(&mounted);
        let mut seen = false;
        let mut measure = |_, kind: &NodeKind, style: ResolvedTextStyle<'_>, _, _| {
            if matches!(kind, NodeKind::Text(_)) {
                seen = true;
                assert_eq!(style.font_size, 19., "{consumer}");
            }
            Size {
                width: 19.,
                height: 19.,
            }
        };
        tree.layout(LayoutPass::new(ViewportMetrics::new([400., 300.])).with_measure(&mut measure));
        assert!(seen, "{consumer}");
    }
}

#[test]
fn spilled_paint_programs_reuse_capacity_across_cascades() {
    let (mut tree, mut store, mut mount) = mount(
        r#"
        export component Main(){ frame &card(w:120px,h:40px,
            radius:changed ? min(20px,max(5px,50%) + 1px) : 10%,
            x:changed ? 50% : 25%, y:50%, filter_blur:10%) {
            when changed { backdrop_blur: 25% }
        }}"#,
    );
    let id = mount.named_node("card").unwrap();
    let path = store.path("changed");
    layout(&mut tree);
    let mut update = |flag: bool| {
        assert!(store.set(path, flag.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_clean(&mount);
        assert!(!tree.node_layout_pending(id));
        assert_eq!(
            tree.resolved_corners(id).top_left,
            if flag { 20. } else { 4. }
        );
        assert_eq!(
            tree.transform(id).unwrap().translate[..2],
            [if flag { 60. } else { 30. }, 20.]
        );
    };
    update(true);
    update(false);
    let stats = allocation_counter::measure(|| {
        for _ in 0..16 {
            update(true);
            update(false);
        }
    });
    assert_eq!(stats.bytes_total, 0, "{stats:?}");
    for flag in [true, false, true, false] {
        assert!(store.set(path, flag.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        let style = tree.style(id).unwrap();
        assert_eq!(style.filter_blur, 4.);
        assert_eq!(style.backdrop_blur, if flag { 10. } else { 0. });
    }
}

#[test]
fn runtime_percent_borders_clamp_content_and_painted_edges() {
    for direction in ["ltr", "rtl"] {
        for edge in ["", "left_", "right_", "top_", "bottom_", "start_", "end_"] {
            let (mut tree, mut store, mut mount) = mount(&format!(
                r#"
            export component Main(){{ col(w:200px,h:200px,direction:.{direction}){{
                frame &card(size:100px,border_{edge}width:pct(amount),border_color:#fff){{ frame &inner(w:100%,h:100%) }}
            }} }}"#
            ));
            let path = store.path("amount");
            for n in [-10., 0., 10., -10.] {
                let _ = store.set(path, fret_data::UiValue::F64(n));
                mount.flush(&mut tree, &mut store).unwrap();
                layout(&mut tree);
                assert_clean(&mount);
                let width = if n > 0. { 20. } else { 0. };
                let expected = ["left_", "right_", "top_", "bottom_"].map(|side| {
                    let physical = match (edge, direction) {
                        ("start_", "ltr") | ("end_", "rtl") => "left_",
                        ("start_", "rtl") | ("end_", "ltr") => "right_",
                        _ => edge,
                    };
                    if edge.is_empty() || physical == side {
                        width
                    } else {
                        0.
                    }
                });
                let [left, right, top, bottom] = expected;
                let inner = tree
                    .local_bounds(mount.named_node("inner").unwrap())
                    .unwrap();
                assert_eq!(
                    [inner.x, inner.y, inner.width, inner.height],
                    [left, top, 100. - left - right, 100. - top - bottom],
                    "{direction} {edge} {n}"
                );
                assert_eq!(
                    tree.inspect_paint_border_widths(mount.named_node("card").unwrap())
                        .unwrap()
                        .0,
                    expected,
                    "{direction} {edge} {n}"
                );
            }
        }
    }
}

#[test]
fn relative_keyframes_follow_border_box_without_restarting() {
    for (end, initial, resized) in [
        ("50%", 60., 100.),
        ("10dp + 25%", 40., 60.),
        ("min(70px,10dp + 25%)", 40., 60.),
    ] {
        let (mut tree, mut store, mut mount) = mount(&format!(
            r#"
            keyframes move_card {{ from {{ x:0px; y:0px }} to {{ x:{end}; y:50% }} }}
            export component Main(){{ col(w:changed ? 200px : 120px,h:120px) {{
                frame &card(w:100%,h:40px) @animation(track:"move",frames:move_card,duration:1s,curve:.linear,fill:.both)
            }} }}"#
        ));
        let id = mount.named_node("card").unwrap();
        layout(&mut tree);
        assert!(tree.tick_animations(0.5));
        assert_eq!(
            tree.transform(id).unwrap().translate[..2],
            [initial * 0.5, 10.]
        );
        let path = store.path("changed");
        assert!(store.set(path, true.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        assert_eq!(
            tree.transform(id).unwrap().translate[..2],
            [resized * 0.5, 10.]
        );
        assert!(tree.tick_animations(0.5));
        assert_eq!(tree.transform(id).unwrap().translate[..2], [resized, 20.]);
        assert!(!tree.animation_running(id));
        assert!(store.set(path, false.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        assert_eq!(tree.transform(id).unwrap().translate[..2], [initial, 20.]);
        assert_clean(&mount);
    }
}

#[test]
fn relative_text_paints_resolve_on_first_layout_and_resize_only() {
    use fret_core::{
        paint::{PaintCache, extract_draw_list},
        text::TextLayoutCache,
    };
    use fret_render::{DrawCmd, DrawList};
    let (mut tree, _, mount) = mount(
        r#"export component Main(){
        col(w:100vw,h:100vh) { text &leaf("Hi",w:100vw,h:100vh,
            text_outline:{width:5%,color:#0f0},
            text_shadow:{offset_x:25%, offset_y:-10%, blur:min(10px,10%), color:#f00}) }
    }"#,
    );
    let id = mount.named_node("leaf").unwrap();
    assert_eq!(tree.node_text_shadow_blur(id), Some(0.));
    let mut text = TextLayoutCache::new();
    assert_eq!(
        text.register_font_bytes(include_bytes!(
            "../../../../registries/fret-ui-app/fonts/InterVariable.ttf"
        )),
        1
    );
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();
    for (size, offset, stroke, blur) in [
        ([120., 40.], [30., -4.], 2., 4.),
        ([200., 80.], [50., -8.], 4., 8.),
        ([120., 40.], [30., -4.], 2., 4.),
    ] {
        tree.layout(LayoutPass::new(ViewportMetrics::new(size)).with_text(&mut text, 1.));
        let rect = tree.local_bounds(id).unwrap();
        assert_eq!([rect.width, rect.height], size);
        assert_eq!(tree.node_text_shadow_blur(id), Some(blur));
        extract_draw_list(&tree, mount.root(), &mut text, &mut cache, 1., &mut list);
        let paints = list
            .commands()
            .iter()
            .filter_map(|cmd| match cmd {
                DrawCmd::GlyphRun {
                    offset,
                    stroke_width,
                    ..
                } => Some((*offset, *stroke_width)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(paints, [(offset, 0.), ([0.; 2], stroke), ([0.; 2], 0.)]);
    }
}

#[test]
fn relative_keyframe_fractional_fill_resolves_after_layout() {
    let (mut tree, _, mount) = mount(
        r#"
    keyframes slide { from { x:0px } to { x:50% } }
    export component Main(){ frame &card(w:120px,h:40px) @animation(track:"slide",frames:slide,duration:1s,iterations:0.5,curve:.linear,fill:.both) }"#,
    );
    let id = mount.named_node("card").unwrap();
    let _ = tree.tick_animations(1.);
    assert!(!tree.animation_running(id));
    layout(&mut tree);
    assert_eq!(tree.transform(id).unwrap().translate[0], 30.);
}

#[test]
fn computed_width_reuses_spilled_radius_storage_across_cache_hits_and_misses() {
    let (mut tree, mut store, mut mount) = mount(
        "export component Main() { col(w:240px,h:80px) { frame &card(w:min(100px,50%),h:40px,radius:changed ? min(20px,max(5px,50%) + 1px) : 0px, opacity:amount > 0.0 ? 0.5 : 1.0) } }",
    );
    let id = mount.named_node("card").unwrap();
    let changed = store.path("changed");
    let amount = store.path("amount");
    layout(&mut tree);
    let mut cycle = || {
        for (flag, n) in [(true, -1.), (false, -1.), (false, 1.)] {
            let _ = store.set(changed, flag.into());
            let _ = store.set(amount, fret_data::UiValue::F64(n));
            mount.flush(&mut tree, &mut store).unwrap();
            assert_clean(&mount);
            assert_eq!(
                tree.resolved_corners(id).top_left,
                if flag { 20. } else { 0. }
            );
        }
    };
    cycle();
    let stats = allocation_counter::measure(|| {
        for _ in 0..16 {
            cycle();
        }
    });
    assert_eq!(stats.bytes_total, 0, "{stats:?}");
}

#[test]
fn conditional_inset_spreads_preserve_each_branch_segment_order() {
    for choice in [
        "changed ? { ...a, ...b } : { ...b, ...a }",
        "match changed { true => { ...a, ...b }, false => { ...b, ...a } }",
    ] {
        let (mut tree, mut store, mut mounted) = mount(&format!(
            "export component Main() {{ let a = {{ start:4dp }}; let b = {{ x:3dp }}; let derived = {choice}; row(pad:{{ top:2dp, ...derived }},size:80dp) {{ frame &leaf(w:.fill,h:1dp) }} }}"
        ));
        let path = store.path("changed");
        for (flag, start) in [(false, 4.), (true, 3.), (false, 4.)] {
            let _ = store.set(path, flag.into());
            mounted.flush(&mut tree, &mut store).unwrap();
            layout(&mut tree);
            assert_clean(&mounted);
            let rect = tree
                .local_bounds(mounted.named_node("leaf").unwrap())
                .unwrap();
            assert_eq!(
                [rect.x, rect.y, rect.width],
                [start, 2., 77. - start],
                "{choice}"
            );
        }
    }
}

#[test]
fn implicit_translation_stops_and_unfilled_restore_follow_resize() {
    for (frames, mid, resized) in [
        ("to { x:50% }", 45., 75.),
        ("from { x:50% }", 45., 75.),
        ("from { x:0px } to { x:50% }", 30., 50.),
        ("from { x:0px } to { x:20px }", 10., 10.),
    ] {
        let (mut tree, mut store, mut mounted) = mount(&format!(
            r#"
            keyframes slide {{ {frames} }}
            export component Main() {{ col(w:changed ? 200px : 120px,h:80px) {{
                frame &card(w:100%,h:40px,x:25%) @animation(track:"slide",frames:slide,duration:1s,curve:.linear,fill:.none)
            }} }}"#
        ));
        let id = mounted.named_node("card").unwrap();
        layout(&mut tree);
        assert!(tree.tick_animations(0.5));
        assert_eq!(tree.transform(id).unwrap().translate[0], mid, "{frames}");
        let path = store.path("changed");
        assert!(store.set(path, true.into()));
        mounted.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        assert_eq!(
            tree.transform(id).unwrap().translate[0],
            resized,
            "{frames}"
        );
        let _ = tree.tick_animations(0.5);
        assert!(!tree.animation_running(id));
        assert_eq!(tree.transform(id).unwrap().translate[0], 50., "{frames}");
        assert_clean(&mounted);
    }
}

#[test]
fn composite_transform_overrides_only_written_relative_lanes() {
    for (field, expected) in [
        ("x:6px", [[6., 20.], [6., 40.]]),
        ("y:6px", [[60., 6.], [100., 6.]]),
    ] {
        let (mut tree, mut store, mut mounted) = mount(&format!(
            "export component Main() {{ col(w:changed ? 200px : 120px,h:changed ? 80px : 40px) {{ frame &card(w:100%,h:100%,x:50%,y:50%,transform:{{{field}}}) }} }}"
        ));
        let id = mounted.named_node("card").unwrap();
        let path = store.path("changed");
        for (flag, value) in [false, true].into_iter().zip(expected) {
            let _ = store.set(path, flag.into());
            mounted.flush(&mut tree, &mut store).unwrap();
            layout(&mut tree);
            assert_eq!(tree.transform(id).unwrap().translate[..2], value, "{field}");
            assert_clean(&mounted);
        }
    }
}

#[test]
fn fixed_property_overrides_retire_deferred_paint_across_resize() {
    use fret_data::UiValue;
    let (mut tree, mut store, mut mounted) = mount(
        "export component Main() { col(w:changed ? 200px : 120px,h:changed ? 80px : 40px) { frame &card(w:100%,h:100%,radius:25%,filter_blur:10%,backdrop_blur:5%,x:50%,y:25%) } }",
    );
    let id = mounted.named_node("card").unwrap();
    let path = store.path("changed");
    layout(&mut tree);
    assert_eq!(tree.resolved_corners(id).top_left, 10.);
    assert_eq!(tree.style(id).unwrap().filter_blur, 4.);
    for (name, value) in [
        ("radius", UiValue::F64(6.)),
        ("filter-blur", UiValue::Null),
        ("translate-x", UiValue::F64(7.)),
    ] {
        assert!(
            tree.node_mut(id).unwrap().apply_property(name, &value),
            "{name}"
        );
    }
    for (flag, h) in [(true, 80.), (false, 40.)] {
        assert!(store.set(path, flag.into()));
        mounted.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        assert_eq!(tree.resolved_corners(id).top_left, 6.);
        assert_eq!(tree.style(id).unwrap().filter_blur, 0.);
        assert_eq!(tree.style(id).unwrap().backdrop_blur, h * 0.05);
        assert_eq!(tree.transform(id).unwrap().translate[..2], [7., h * 0.25]);
        assert_clean(&mounted);
    }
}

#[test]
fn ratio_div_round_trip() {
    let (mut tree, mut store, mut mount) = mount(
        r#"export component Main() {
        col {
            frame &dynamic(opacity: ratio_div(2, amount, 1))
            frame &constant(opacity: ratio_div(2, 3, 0))
        }
    }"#,
    );
    let dynamic = mount.named_node("dynamic").unwrap();
    let fixed = mount.named_node("constant").unwrap();
    let path = store.path("amount");
    for (den, expected) in [(-1., 0f32), (0., 1.), (1., 1.), (3., 2. / 3.)] {
        assert!(store.set(path, fret_data::UiValue::F64(den)));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_clean(&mount);
        assert_eq!(
            tree.style(dynamic).unwrap().opacity.to_bits(),
            expected.to_bits()
        );
        assert_eq!(
            tree.style(fixed).unwrap().opacity.to_bits(),
            (2f32 / 3.).to_bits()
        );
    }
}

#[test]
fn query_paint_resize() {
    let (mut tree, mut store, mut mount) = mount(
        r#"export component Main() {
        col(w:100vw,h:80px) @container(axis:.inline) {
            frame &target(size:10px,bg:#000) { when container.w > 100px { bg:#fff; opacity:0.5; blend_mode:.multiply } }
        }
    }"#,
    );
    let node = mount.named_node("target").unwrap();
    for width in [80., 160., 90.] {
        tree.layout(LayoutPass::new(ViewportMetrics::new([width, 180.])));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_clean(&mount);
        let style = tree.style(node).unwrap();
        assert_eq!(style.opacity, if width > 100. { 0.5 } else { 1. });
        assert_eq!(
            style.blend_mode,
            if width > 100. {
                fret_render::BlendMode::Multiply
            } else {
                fret_render::BlendMode::SrcOver
            }
        );
        assert_eq!(style.background.r, if width > 100. { 1. } else { 0. });
        assert!(!mount.has_pending_container_feedback(&tree, mount.root()));
    }
}

#[test]
fn size_helper_axes() {
    let (mut tree, _, mount) = mount(
        r#"export component Main(){
        col(w:400px,h:100px) {
            frame &first(w:clamp(240dp,50%,.unbounded),h:10px)
            frame &second(w:at_least(240dp,50%),h:10px)
            frame &third(w:at_most(320dp),h:10px) { frame(w:400px) }
            frame &fourth(w:at_most(50%,320dp),h:10px)
        }
    }"#,
    );
    layout(&mut tree);
    for (name, width) in [
        ("first", 240.),
        ("second", 240.),
        ("third", 320.),
        ("fourth", 200.),
    ] {
        assert_eq!(
            tree.local_bounds(mount.named_node(name).unwrap())
                .unwrap()
                .width,
            width,
            "{name}"
        );
    }
}

#[test]
fn precise_line_height() {
    use fret_core::text::LineHeight;
    let (mut tree, _, mount) = mount(
        r#"tokens Type { body: TextStyle = {font_size:13dp,line_height:20dp}; other: TextStyle = {line_height:24dp} }
    export component Main(){
        col(text_style:$Type.body) {
            text &inherited("a")
            text &absolute("a",line_height:22dp)
            text &projected("a",line_height:$Type.other.line_height)
            rich_text &rich_label(rich([span("One"), span(" two", font_weight:700)]),line_height:20dp)
            text &relative("a",line_height:1.4x)
        }
    }"#,
    );
    let ids = [
        "inherited",
        "absolute",
        "relative",
        "projected",
        "rich_label",
    ]
    .map(|name| mount.named_node(name).unwrap());
    let mut measured = [false; 5];
    let mut measure = |node, _: &NodeKind, style: ResolvedTextStyle<'_>, _, _| {
        if let Some(i) = ids.iter().position(|&id| id == node) {
            assert_eq!(style.font_size, 13.);
            assert_eq!(
                style.line_height,
                if i == 2 {
                    LineHeight::FontSizeRelative(1.4)
                } else {
                    LineHeight::Absolute([20., 22., 0., 24., 20.][i])
                }
            );
            measured[i] = true;
        }
        Size {
            width: 20.,
            height: 20.,
        }
    };
    tree.layout(LayoutPass::new(ViewportMetrics::new([400., 300.])).with_measure(&mut measure));
    assert_eq!(measured, [true; 5]);
}

#[test]
fn precise_line_height_environment() {
    use fret_core::text::LineHeight;
    let (mut tree, mut store, mut mount) = mount(
        r#"export component Main() {
            col {
                text &scaled("a", line_height:1.25rem)
                text &mixed("b", line_height:calc(1rem + 4dp))
                text &fixed("c", w:80px, h:20px, font_size:14px, line_height:20px)
            }
        }"#,
    );
    let ids = ["scaled", "mixed", "fixed"].map(|name| mount.named_node(name).unwrap());
    for scale in [1., 1.5, 1.] {
        let env = fret_data::SurfaceEnvironment::new(ViewportMetrics::new([400., 300.]), 1., 1.)
            .with_font_scale(scale);
        mount.set_surface_environment(env);
        mount.flush(&mut tree, &mut store).unwrap();
        let root = env.viewport.root_font_size();
        let mut measured = [false; 3];
        let mut measure = |node, _: &NodeKind, style: ResolvedTextStyle<'_>, _, _| {
            if let Some(i) = ids.iter().position(|&id| id == node) {
                assert_eq!(
                    style.line_height,
                    LineHeight::Absolute([root * 1.25, root + 4., 20.][i]),
                    "index {i}, root {root}"
                );
                measured[i] = true;
            }
            Size {
                width: 20.,
                height: 20.,
            }
        };
        tree.layout(LayoutPass::new(env.viewport).with_measure(&mut measure));
        assert!(measured[0] && measured[1]);
        if scale != 1. {
            assert!(!measured[2], "fixed px line box must reuse its measurement");
        }
    }
}

#[test]
fn logical_offsets_share_direction_and_placement() {
    use fret_core::Direction;
    let (mut tree, mut store, mut mount) = mount(
        r#"skin Shift { offset_inline:5px; offset_block:2px }
        export component Main() {
        stack(w:100px,h:50px) {
            frame &logical(size:20px, anchor:.start, offset_inline:5px, offset_block:2px)
            frame &styled(size:20px, anchor:.start, skin:Shift)
        }
    }"#,
    );
    let ids = ["logical", "styled"].map(|name| mount.named_node(name).unwrap());
    for (direction, expected) in [(Direction::Ltr, 5.), (Direction::Rtl, 75.)] {
        tree.set_root_language(direction, None);
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([100., 50.])));
        let [a, b] = ids.map(|id| tree.local_bounds(id).unwrap());
        assert_eq!(a, b);
        assert_eq!(a.x, expected);
        assert_eq!(a.y, 17.);
    }
}

#[test]
fn dynamic_size_helpers() {
    let (mut tree, mut store, mut mount) = mount(
        r#"export component Main() {
        col(w:400px,h:100px) {
            frame &low(w:at_least(changed ? 300dp : 240dp, 50%), h:10px)
            frame &high(w:at_most(50%, changed ? 180dp : 320dp), h:10px)
        }
    }"#,
    );
    let path = store.path("changed");
    for (flag, expected) in [
        (false, [240., 200.]),
        (true, [300., 180.]),
        (false, [240., 200.]),
    ] {
        store.try_set(path, flag.into()).unwrap();
        mount.flush(&mut tree, &mut store).unwrap();
        layout(&mut tree);
        assert_clean(&mount);
        assert_eq!(
            ["low", "high"].map(|name| tree
                .local_bounds(mount.named_node(name).unwrap())
                .unwrap()
                .width),
            expected
        );
    }
}

#[test]
fn projected_line_height_and_inline_metrics() {
    use fret_core::text::LineHeight::*;
    let (mut tree, mut store, mut mount) = mount(
        r#"tokens T {
        a:TextStyle = {line_height:1.5x}
        b:TextStyle = {line_height:2rem}
    }
    export component Main(){
        let lh = $T.b.line_height
        col {
            text &inline_static("a",text_style:{font_size:13dp,line_height:19dp})
            text &inline_live("b",text_style:{font_size:13dp,line_height:changed ? 23dp : 25dp})
            text &local_height("c",line_height:lh)
            text &choice("d",line_height:changed ? $T.a.line_height : $T.b.line_height)
            text &matched("e",line_height:match changed {true => $T.a.line_height,false => $T.b.line_height})
        }
    }"#,
    );
    let ids = [
        "inline_static",
        "inline_live",
        "local_height",
        "choice",
        "matched",
    ]
    .map(|name| mount.named_node(name).unwrap());
    let view = ViewportMetrics::new([400., 300.]);
    let mut seen = [None; 5];
    for changed in [false, true, false] {
        let path = store.path("changed");
        let _ = store.set(path, changed.into());
        mount.flush(&mut tree, &mut store).unwrap();
        assert_clean(&mount);
        let mut measure = |node, _: &NodeKind, s: ResolvedTextStyle<'_>, _, _| {
            if let Some(i) = ids.iter().position(|&id| id == node) {
                if i < 2 {
                    assert_eq!(s.font_size, 13.);
                }
                seen[i] = Some(s.line_height);
            }
            Size {
                width: 20.,
                height: 20.,
            }
        };
        tree.layout(LayoutPass::new(view).with_measure(&mut measure));
        let rem = Absolute(2. * view.root_font_size());
        let selected = if changed { FontSizeRelative(1.5) } else { rem };
        assert_eq!(
            seen,
            [
                Absolute(19.),
                Absolute(if changed { 23. } else { 25. }),
                rem,
                selected,
                selected
            ]
            .map(Some)
        );
    }
}

#[test]
fn line_height_switches_domains_with_the_lexical_theme() {
    use fret_core::text::LineHeight::*;
    let (mut tree, mut store, mut mount) = mount(
        r#"
    tokens T { a: TextStyle={ line_height:1.75x } }
    theme big for T { a={line_height:31px} }
    export component Main(){col @theme(apply:changed ? big : T){text("a",line_height:$T.a.line_height)}}"#,
    );
    let path = store.path("changed");
    for (flag, expected) in [
        (false, FontSizeRelative(1.75)),
        (true, Absolute(31.)),
        (false, FontSizeRelative(1.75)),
    ] {
        let _ = store.set(path, flag.into());
        mount.flush(&mut tree, &mut store).unwrap();
        assert_clean(&mount);
        let mut seen = false;
        let mut measure = |_, kind: &NodeKind, s: ResolvedTextStyle<'_>, _, _| {
            if matches!(kind, NodeKind::Text(_)) {
                assert_eq!(s.line_height, expected);
                seen = true;
            }
            Size {
                width: 20.,
                height: 20.,
            }
        };
        tree.layout(LayoutPass::new(ViewportMetrics::new([400., 300.])).with_measure(&mut measure));
        assert!(seen);
    }
}

#[test]
fn rtl_is_a_structural_query_in_both_pseudo_encodings() {
    for (wide, extra) in [
        (false, ""),
        (true, "frame { when .focus_within { bg:#123 } }"),
    ] {
        let body = format!(
            "export component Main() {{col(w:100vw) @container(axis:.inline) {{frame {{ when container.w > 30dp && .rtl {{bg:#abc}}; when container.w > 30dp && .high_contrast {{opacity:0.5}} }} {extra} }} }}"
        );
        let bundle = FretBundle::compile_single_module(&format!("@fret(1)\n{body}")).unwrap();
        let rom = bundle
            .section(fret_loader::SectionKind::TemplateRom)
            .unwrap();
        let flags = u32::from_le_bytes(rom[12..16].try_into().unwrap());
        assert_eq!(flags & fret_loader::TEMPLATE_WIDE_PSEUDO != 0, wide);
        let _ = mount(&body);
    }
}

#[test]
fn percent_host_line_box_falls_back_to_its_parent() {
    use fret_core::text::LineHeight;
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly height:Length="height"
export component Main(){
    let mixed = calc(height + 4dp)
    col(line_height:17dp) {
        text &direct("live",line_height:height)
        text &stored("stored",line_height:mixed)
    }
}"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let path = store.path("height");
    assert!(store.set(path, fret_data::UiValue::Length(Length::Px(28.))));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[path]),
        )
        .unwrap();
    for (value, expected) in [
        (Length::Px(28.), 28.),
        (Length::Percent(50.), 17.),
        (Length::Px(31.), 31.),
    ] {
        let _ = store.set(path, fret_data::UiValue::Length(value));
        mount.flush(&mut tree, &mut store).unwrap();
        let stored = mount.named_node("stored").unwrap();
        let mut seen = [false; 2];
        let mut measure = |id, kind: &NodeKind, s: ResolvedTextStyle<'_>, _, _| {
            if matches!(kind, NodeKind::Text(_)) {
                let index = usize::from(id == stored);
                let expected = if id == stored && !matches!(value, Length::Percent(_)) {
                    expected + 4.
                } else {
                    expected
                };
                assert_eq!(s.line_height, LineHeight::Absolute(expected));
                seen[index] = true;
            }
            Size {
                width: 20.,
                height: 20.,
            }
        };
        tree.layout(LayoutPass::new(ViewportMetrics::new([400., 300.])).with_measure(&mut measure));
        assert_eq!(seen, [true, true]);
    }
}

#[test]
fn ratio_div_mixed_arms() {
    let (mut tree, mut store, mut ui) = mount(
        r#"export component Main(){
        let b = changed
        let x = amount
        let n = changed ? 9223372036854775807 : 9223372036854775806
        col {
            frame &a(opacity:ratio_div(b ? n : x,4,0))
            frame &b1(opacity:ratio_div(b ? x : n,4,0))
            frame &c(opacity:ratio_div(b ? n : 1.2,4,0))
            frame &d(opacity:ratio_div(match b {true=>n,false=>x},4,0))
            frame &e(opacity:ratio_div(1,b ? n : x,0))
        }
    }"#,
    );
    let amount = store.path("amount");
    assert!(store.set(amount, fret_data::UiValue::F64(2.)));
    for b in [true, false] {
        let flag = store.path("changed");
        let _ = store.set(flag, b.into());
        ui.flush(&mut tree, &mut store).unwrap();
        assert_clean(&ui);
        let got = ["a", "b1", "c", "d", "e"]
            .map(|name| tree.style(ui.named_node(name).unwrap()).unwrap().opacity);
        assert_eq!(
            got,
            if b {
                [1., 0.5, 1., 1., 1. / (i64::MAX as f32)]
            } else {
                [0.5, 1., 0.3, 0.5, 0.5]
            }
        );
    }
}

#[test]
fn ratio_div_nonfinite_environment() {
    let (mut tree, mut store, mut ui) = mount(
        r#"export component Main(){frame &a(opacity:ratio_div(2,$env.sdr_white_scale,50%))}"#,
    );
    for scale in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 8.] {
        let mut env =
            fret_data::SurfaceEnvironment::new(ViewportMetrics::new([400., 300.]), 1., 1.);
        env.sdr_white_scale = scale;
        ui.set_surface_environment(env);
        ui.flush(&mut tree, &mut store).unwrap();
        assert_clean(&ui);
        assert_eq!(
            tree.style(ui.named_node("a").unwrap()).unwrap().opacity,
            if scale.is_finite() { 0.25 } else { 0.5 }
        );
    }
}

#[test]
fn line_height_only_dependencies() {
    use fret_core::text::LineHeight;
    let (mut tree, mut store, mut ui) = mount(
        r#"tokens T {a:TextStyle={line_height:2rem}; b:TextStyle={line_height:20dp}}
    export component Main(){col {
        text &a("a",text_style:$T.a)
        text &b("b",line_height:$T.a.line_height)
        text &c("c",text_style:$T.b)
        text &d("d",line_height:$T.b.line_height)
        text &e("e",line_height:20dp)
        text &f("f",line_height:2rem)
    }}"#,
    );
    let ids = ["a", "b", "c", "d", "e", "f"].map(|name| ui.named_node(name).unwrap());
    let mut heights = [None; 6];
    for (font, hud) in [(1., 1.), (2., 1.), (2., 1.5), (1., 1.5), (1., 1.)] {
        let env = fret_data::SurfaceEnvironment::new(ViewportMetrics::new([400., 300.]), 1., 1.)
            .with_font_scale(font)
            .with_hud_scale(hud);
        ui.set_surface_environment(env);
        ui.flush(&mut tree, &mut store).unwrap();
        let mut measure = |node, _: &NodeKind, s: ResolvedTextStyle<'_>, _, _| {
            if let Some(i) = ids.iter().position(|&id| id == node) {
                heights[i] = Some(s.line_height);
            }
            Size {
                width: 20.,
                height: 20.,
            }
        };
        tree.layout(LayoutPass::new(env.viewport).with_measure(&mut measure));
        let rem = env.viewport.root_font_size() * 2.;
        let dp = 20. * hud;
        assert_eq!(
            heights,
            [rem, rem, dp, dp, dp, rem].map(|n| Some(LineHeight::Absolute(n)))
        );
    }
}

#[test]
fn style_and_height_branches() {
    use fret_core::text::LineHeight::*;
    let (mut tree, mut store, mut ui) = mount(
        r#"tokens T {a:TextStyle={line_height:29dp}; b:TextStyle={line_height:1.75x}}
    export component Main(){
        let local:TextStyle = changed ? {font_size:12dp,line_height:20dp} : {font_size:14dp,line_height:24dp}
        col(font_size:16px) {
            text &a("a",text_style:changed ? {font_size:12dp,line_height:20dp} : {font_size:14dp,line_height:24dp})
            text &b("b",text_style:match changed {true=>{line_height:20dp},false=>{line_height:24dp}})
            text &c("c",text_style:changed ? {font_size:12dp,line_height:1.4x} : {font_size:14dp,line_height:1.5x})
            text &d("d",text_style:changed ? {font_size:18dp,line_height:1.4x} : {line_height:24dp})
            text &e("e",line_height:changed ? $T.b.line_height : 20dp)
            text &f("f",line_height:changed ? $T.a.line_height : 1.5x)
            text &g("g",line_height:changed ? 20dp : 1.4x)
            text &h("h",text_style:{line_height:match changed {true=>20dp,false=>1.4x}})
            text &i("i",text_style:local)
        }
    }"#,
    );
    let ids =
        ["a", "b", "c", "d", "e", "f", "g", "h", "i"].map(|name| ui.named_node(name).unwrap());
    let mut seen = [None; 9];
    for b in [false, true, false] {
        let flag = store.path("changed");
        let _ = store.set(flag, b.into());
        ui.flush(&mut tree, &mut store).unwrap();
        assert_clean(&ui);
        let mut measure = |node, _: &NodeKind, s: ResolvedTextStyle<'_>, _, _| {
            if let Some(i) = ids.iter().position(|&id| id == node) {
                let expected_size = if i == 3 && b {
                    18.
                } else if matches!(i, 0 | 2 | 8) {
                    if b { 12. } else { 14. }
                } else {
                    16.
                };
                assert_eq!(s.font_size, expected_size, "node {i}");
                seen[i] = Some(s.line_height);
            }
            Size {
                width: 20.,
                height: 20.,
            }
        };
        tree.layout(LayoutPass::new(ViewportMetrics::new([400., 300.])).with_measure(&mut measure));
        let x = FontSizeRelative;
        let px = Absolute;
        let expected = if b {
            [
                px(20.),
                px(20.),
                x(1.4),
                x(1.4),
                x(1.75),
                px(29.),
                px(20.),
                px(20.),
                px(20.),
            ]
        } else {
            [
                px(24.),
                px(24.),
                x(1.5),
                px(24.),
                px(20.),
                x(1.5),
                x(1.4),
                x(1.4),
                px(24.),
            ]
        };
        assert_eq!(seen, expected.map(Some));
    }
}

#[test]
fn nonfinite_arithmetic_still_faults() {
    use fret_data::{expr::EvalFault, runtime::LowerFaultKind};
    let (mut tree, mut store, mut ui) =
        mount(r#"export component Main(){frame(opacity:ratio($env.sdr_white_scale + 1))}"#);
    for scale in [f32::INFINITY, f32::NAN] {
        let mut env =
            fret_data::SurfaceEnvironment::new(ViewportMetrics::new([400., 300.]), 1., 1.);
        env.sdr_white_scale = scale;
        ui.clear_lower_faults();
        ui.set_surface_environment(env);
        ui.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            ui.lower_faults()[0].kind(),
            LowerFaultKind::Vm(EvalFault::NonFinite)
        );
    }
}
