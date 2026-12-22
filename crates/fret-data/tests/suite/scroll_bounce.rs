use fret_core::{
    UiTree,
    behaviors::ScrollBounceConfig,
    layout::{LayoutPass, Length, RootSizing, ViewportMetrics},
};
use fret_data::{
    DataStore, UiValue,
    runtime::{BundleMountOptions, FretBundle},
};

const CONFIG: &str = "{ enabled: false, resistance: ratio(0.4), max_overscroll: 48px, response: 12.0, damping: 0.8 }";

fn source(property: &str) -> String {
    format!(
        "@fret(1)\nexport component Main() {{ scroll_view &scroller(axis: .y, w: 100px, h: 100px{property}) {{ frame(w: 100px, h: 300px) }} }}"
    )
}

fn expected() -> ScrollBounceConfig {
    ScrollBounceConfig::default()
        .with_enabled(false)
        .with_resistance(0.4)
        .with_max_overscroll_ratio(48.0)
        .with_rebound_response(12.0)
        .with_rebound_damping(0.8)
}

#[test]
fn typed_bounce_round_trips_without_host_record_metadata() {
    let source = format!(
        r#"@fret(1)
struct Bounce {{ enabled: Bool, response: Number, resistance: Ratio, damping: Number, max_overscroll: Length }}
component Area(bounce: Bounce?) {{
    scroll_view(axis: .y, w: 100px, h: 100px, scroll_bounce: bounce) {{ frame(w: 100px, h: 300px) }}
}}
export component Main() {{ Area &scroller(bounce: {CONFIG}) }}
"#
    );
    let bundle = FretBundle::compile_single_module(&source).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mounted = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.scroll_bounce_config(mounted.named_node("scroller").unwrap()),
        expected()
    );
}

#[test]
fn bounce_null_and_removal_restore_exact_defaults_for_both_reload_paths() {
    let authored =
        FretBundle::compile_single_module(&source(&format!(", scroll_bounce: {CONFIG}"))).unwrap();
    for streaming in [false, true] {
        for cleared in ["", ", scroll_bounce: null"] {
            let cleared = FretBundle::compile_single_module(&source(cleared)).unwrap();
            let mut tree = UiTree::new();
            let mut store = DataStore::new();
            let mut mounted = authored
                .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
                .unwrap();
            let node = mounted.named_node("scroller").unwrap();
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([100.0, 100.0]))
                    .for_root(mounted.root(), RootSizing::Surface),
            );
            assert_eq!(tree.scroll_bounce_config(node), expected());
            assert!(tree.set_scroll_offset(node, [0.0, 50.0]));
            for (replacement, config) in [
                (&authored, expected()),
                (&cleared, ScrollBounceConfig::default()),
            ] {
                if streaming {
                    mounted
                        .reload_streaming(
                            replacement,
                            "Main",
                            &mut tree,
                            &mut store,
                            BundleMountOptions::default(),
                        )
                        .unwrap();
                } else {
                    mounted
                        .reload(
                            replacement,
                            "Main",
                            &mut tree,
                            &mut store,
                            BundleMountOptions::default(),
                        )
                        .unwrap();
                }
                assert_eq!(mounted.named_node("scroller"), Some(node));
                assert_eq!(tree.scroll_bounce_config(node), config);
                assert_eq!(tree.scroll_offset(node), [0.0, 50.0]);
            }
        }
    }
}

#[test]
fn bounce_dynamic_invalid_values_fail_closed_and_idle_frames_do_not_allocate() {
    let source = r#"@fret(1)
extern readonly limit: Length = "limit"
extern readonly response: Number = "response"
extern readonly clear: Bool = "clear"
export component Main() {
    scroll_view &scroller(w: 100px, h: 100px, scroll_bounce: clear ? null : {
        enabled: false, resistance: 0.4, max_overscroll: limit, response: response, damping: 0.8
    }) { frame(h: 300px) }
}
"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let paths = ["limit", "response", "clear"].map(|name| store.path(name));
    assert!(store.set(paths[0], UiValue::Length(Length::Px(48.0))));
    assert!(store.set(paths[1], UiValue::F64(12.0)));
    assert!(store.set(paths[2], UiValue::Bool(false)));
    let mut mounted = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&paths),
        )
        .unwrap();
    let node = mounted.named_node("scroller").unwrap();
    assert_eq!(tree.scroll_bounce_config(node), expected());
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 100.0])));
    tree.track_layout_solves(true);
    assert!(!store.set(paths[1], UiValue::F64(f64::INFINITY)));
    assert!(!store.set(paths[1], UiValue::F64(f64::NAN)));
    for invalid in [UiValue::F64(0.0), UiValue::F64(-1.0), UiValue::F64(1001.0)] {
        assert!(store.set(paths[1], invalid));
        mounted.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.scroll_bounce_config(node),
            ScrollBounceConfig::default()
        );
    }
    assert!(store.set(paths[1], UiValue::F64(12.0)));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.scroll_bounce_config(node), expected());
    assert!(store.set(paths[2], UiValue::Bool(true)));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.scroll_bounce_config(node),
        ScrollBounceConfig::default()
    );
    mounted.flush(&mut tree, &mut store).unwrap();
    let allocations = allocation_counter::measure(|| {
        for _ in 0..120 {
            mounted.flush(&mut tree, &mut store).unwrap();
        }
    });
    assert_eq!(tree.layout_solve_count(), 0);
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
}

#[test]
fn bounce_limit_is_checked_after_hud_scale_resolution() {
    let config = CONFIG.replace("48px", "5000dp");
    let bundle =
        FretBundle::compile_single_module(&source(&format!(", scroll_bounce: {config}"))).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let id = mount.named_node("scroller").unwrap();
    for (scale, config) in [
        (0.5, expected().with_max_overscroll_ratio(2500.0)),
        (1.0, ScrollBounceConfig::default()),
    ] {
        store.set_surface_environment(
            &tree,
            mount.root(),
            fret_data::SurfaceEnvironment::new(ViewportMetrics::new([100.0; 2]), 1.0, 1.0)
                .with_hud_scale(scale),
        );
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.scroll_bounce_config(id), config);
    }
}
