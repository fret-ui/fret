//! End-to-end coverage of lexical container queries in the retained bundle runtime.

#![cfg(feature = "source")]
#![forbid(unsafe_code)]

use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package};
use fret_core::{
    UiTree,
    layout::{LayoutPass, Length, RootSizing, ViewportMetrics},
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue,
    runtime::{BundleMountOptions, FretBundle},
};
use fret_loader::MountProfile;
use fret_render::{Color, Corners};

fn app(source: &str) -> FretBundle {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname = 'queries'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    fs.insert_text("src/main.fret", source);
    let output = compile_package(&fs, "", None, &CompileOptions::default());
    let bytes = output
        .fretb
        .unwrap_or_else(|| panic!("{:?}", output.diagnostics));
    FretBundle::from_fretb(&bytes, &MountProfile::default()).unwrap()
}

#[test]
fn nested_single_axis_hosts_supply_the_nearest_compatible_dimension() {
    let bundle = app(r##"@fret(1)
export component Main() {
    col &outer(w: 240px, h: 280px) @container(axis: .block) {
        col &inner(w: 120px, h: 80px) @container(axis: .inline) {
            frame &leaf(w: 20px, h: 20px, bg: #000) {
                when container.w >= 100px { w: 48px }
                when container.h >= 200px { h: 40px }
                when container.w >= 100px && container.h >= 200px { bg: #fff }
            }
        }
    }
}
"##);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let outer = mount.named_node("outer").unwrap();
    let inner = mount.named_node("inner").unwrap();
    let leaf = mount.named_node("leaf").unwrap();

    tree.layout(LayoutPass::new(ViewportMetrics::new([300.0, 300.0])));
    assert_eq!(tree.container_query_matches(outer), Some(1));
    assert_eq!(tree.container_query_matches(inner), Some(1));
    let bounds = tree.bounds(leaf).unwrap();
    assert_eq!([bounds.width, bounds.height], [48.0, 40.0]);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(leaf).unwrap().background, Color::WHITE);
}

#[test]
fn reusable_component_tracks_parent_width_height_and_flow_direction() {
    let bundle = app(r#"@fret(1)
component Fields() {
    flow(key: "fields", w: 40px, h: 40px, dir: .row, gap: 2px,
         opacity: container.w / 400px) {
        when container.w >= 100px { w: 76px }
        when container.h >= 90px { h: 64px; dir: .col }
        frame(w: 10px, h: 10px)
        frame(w: 10px, h: 10px)
    }
}export component Main() {
    col &host(w: 100vw, h: 100vh) @container(axis: .size) { Fields() }
}
"#);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let host = mount.named_node("host").unwrap();
    let fields = tree.find_by_key(host, "fields").unwrap();
    let second = tree.children(fields)[1];
    for (viewport, size, offset) in [
        ([80.0, 60.0], [40.0, 40.0], [12.0, 0.0]),
        ([160.0, 60.0], [76.0, 40.0], [12.0, 0.0]),
        ([160.0, 120.0], [76.0, 64.0], [0.0, 12.0]),
        ([80.0, 60.0], [40.0, 40.0], [12.0, 0.0]),
    ] {
        let layout = || LayoutPass::new(ViewportMetrics::new(viewport));
        tree.layout(layout());
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
        let bounds = tree.local_bounds(fields).unwrap();
        let position = tree.local_bounds(second).unwrap();
        assert_eq!([bounds.width, bounds.height], size);
        assert_eq!([position.x, position.y], offset);
        assert_eq!(tree.style(fields).unwrap().opacity, viewport[0] / 400.0);
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
        assert!(!mount.has_pending_container_feedback(&tree, host));
        assert_eq!(tree.local_bounds(fields), Some(bounds));
        assert_eq!(tree.local_bounds(second), Some(position));
    }
}

#[test]
fn a_padded_fit_container_cannot_feed_its_own_width_back_through_a_child_component() {
    use fret_core::{WakeDemand, layout::AxisSizing, paint::PaintCache, text::TextLayoutCache};
    use fret_data::frame::{SurfaceFrame, SurfaceFrameInput};
    use fret_render::DrawList;

    let bundle = app(r#"@fret(1)
component Fields() {
    frame(key: "fields", w: container.w, h: container.h / 2, pad: 2px) {
        when container.w > 100px { gap: 6px }
    }
}
export component Main() {
    row(w: 300px, h: 120px) {
        stack &host(w: .fit, h: 80px, pad: 8px) @container(axis: .size) { Fields() }
    }
}
"#);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let host = mount.named_node("host").unwrap();
    let fields = tree.find_by_key(host, "fields").unwrap();
    let (mut text, mut paint, mut draw) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    let mut present = |tree: &mut UiTree, mount: &mut fret_data::runtime::MountedBundle| {
        let root = mount.root();
        tree.admit_anim_frame_requests(root);
        SurfaceFrame {
            tree,
            store: &mut store,
            text: &mut text,
            paint_cache: &mut paint,
            draw_list: &mut draw,
        }
        .finish_with_bundle_context(
            SurfaceFrameInput::new(root, ViewportMetrics::new([300.0, 120.0]), 1.0, 0.0),
            &mut [mount],
            (),
            |(), input, tree, text| input.layout(tree, text),
            |(), tree, store, bundles| {
                store.publish_frame_with_bundles(
                    tree,
                    [],
                    bundles.iter_mut().map(|bundle| &mut **bundle),
                )?;
                Ok(())
            },
            |()| None,
        )
        .unwrap()
    };

    for (sizing, width, field_width, mask) in [
        (AxisSizing::Fit, None, 4.0, 0),
        (AxisSizing::Length(Length::Px(160.0)), Some(160.0), 160.0, 1),
        (AxisSizing::Fit, None, 4.0, 0),
        (AxisSizing::Auto, None, 4.0, 0),
    ] {
        tree.node_mut(host)
            .unwrap()
            .edit_style(|style| style.w = Some(sizing))
            .unwrap();
        for _ in 0..6 {
            let result = present(&mut tree, &mut mount);
            assert_eq!(
                tree.container_query_extents(host),
                [width, Some(80.0)],
                "{sizing:?}"
            );
            assert_eq!(tree.container_query_matches(host), Some(mask));
            assert_eq!(
                tree.local_bounds(host).unwrap().width,
                width.unwrap_or(20.0)
            );
            let bounds = tree.local_bounds(fields).unwrap();
            assert_eq!([bounds.width, bounds.height], [field_width, 40.0]);
            assert!(!mount.has_pending_container_feedback(&tree, mount.root()));
            assert_eq!(result.wake, WakeDemand::Parked, "{sizing:?}");
        }
    }
}

#[test]
fn physical_anchors_reproject_against_the_parents_live_writing_direction() {
    use fret_core::Direction;

    let bundle = app(r#"@fret(1)
export component Main() {
    stack(w: 100px, h: 50px) {
        frame &left(w: 20px, h: 10px, anchor: .top_left, direction: .ltr)
        frame &right(w: 20px, h: 10px, anchor: .bottom_right)
        frame &start(w: 20px, h: 10px, anchor: .start)
    }
}
"#);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let [left, right, start] =
        ["left", "right", "start"].map(|name| mount.named_node(name).unwrap());
    for (direction, logical_x) in [
        (Direction::Ltr, 0.0),
        (Direction::Rtl, 80.0),
        (Direction::Ltr, 0.0),
    ] {
        tree.set_root_language(direction, None);
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 50.0])));
        assert_eq!(tree.local_bounds(left).unwrap().x, 0.0);
        assert_eq!(tree.local_bounds(right).unwrap().x, 80.0);
        assert_eq!(tree.local_bounds(start).unwrap().x, logical_x);
    }
}

#[test]
fn physical_anchor_reads_the_layout_parent_through_contents() {
    use fret_core::Direction;

    let bundle = app(r#"@fret(1)
export component Main() {
    stack &layout(w: 100px, h: 50px) {
        col(display: .contents, direction: .rtl) {
            frame &left(w: 20px, h: 10px, anchor: .top_left)
            frame &right(w: 20px, h: 10px, anchor: .bottom_right)
        }
    }
}
"#);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let [layout, left, right] =
        ["layout", "left", "right"].map(|name| mount.named_node(name).unwrap());
    assert_eq!(tree.layout_box_parent(left), Some(layout));
    for direction in [Direction::Ltr, Direction::Rtl, Direction::Ltr] {
        tree.set_root_language(direction, None);
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 50.0])));
        assert_eq!(tree.local_bounds(left).unwrap().x, 0.0);
        assert_eq!(tree.local_bounds(right).unwrap().x, 80.0);
    }
}

#[test]
fn structural_queries_use_the_latest_settled_width_in_one_flush() {
    let bundle = app(r#"@fret(1)
export component Main() {
    col &host(w: 100vw, h: 80px) @container(axis: .inline) {
        col &body {
            when container.w > 1px { opacity: 0.8 }
            if container.w > 100px { text &wide("Wide") }
            else { text &narrow("Narrow") }
        }
    }
}
"#);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let host = mount.named_node("host").unwrap();
    for (width, visible, hidden) in [(80.0, "narrow", "wide"), (160.0, "wide", "narrow")] {
        tree.layout(LayoutPass::new(ViewportMetrics::new([width, 80.0])));
        assert_eq!(tree.local_bounds(host).unwrap().width, width);
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(mount.named_node(visible).is_some());
        assert!(mount.named_node(hidden).is_none());
    }
}

#[test]
fn exact_size_readers_refresh_without_a_breakpoint_crossing() {
    let bundle = app(r#"@fret(1)
export component Main() {
    col &host(w: 100vw, h: 80px) @container(axis: .inline) {
        frame &reader(w: 20px, h: 20px, opacity: container.w / 400px) {
            when container.w > 1px { radius: 4px }
        }
        frame &exact_only(w: 20px, h: 20px, opacity: container.w / 400px)
    }
}
"#);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let host = mount.named_node("host").unwrap();
    let readers = ["reader", "exact_only"].map(|name| mount.named_node(name).unwrap());
    for (width, opacity) in [(100.0, 0.25), (200.0, 0.5)] {
        tree.layout(LayoutPass::new(ViewportMetrics::new([width, 80.0])));
        assert_eq!(tree.container_query_matches(host), Some(1));
        mount.flush(&mut tree, &mut store).unwrap();
        for reader in readers {
            assert_eq!(tree.style(reader).unwrap().opacity, opacity);
        }
    }
}

#[test]
fn hot_reload_resolves_branches_and_paint_from_the_new_retained_container() {
    let source = r#"@fret(1)
export component Main() {
    col &outer(w: 160px, h: 100px) @container(axis: .inline) {
        col &inner(w: 80px, h: 60px) {
            col &reader(w: 20px, h: 20px, opacity: container.w / 400px) {
                if container.w > 100px { text &wide("Wide") }
                else { text &narrow("Narrow") }
            }
        }
    }
}
"#;
    let replacement = app(&source.replace("h: 60px) {", "h: 60px) @container(axis: .inline) {"));
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let options = BundleMountOptions::default();
    let mut mount = app(source)
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let [outer, inner, reader] =
        ["outer", "inner", "reader"].map(|name| mount.named_node(name).unwrap());
    let pass = || LayoutPass::new(ViewportMetrics::new([200.0, 120.0]));
    tree.layout(pass());
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.local_bounds(outer).unwrap().width, 160.0);
    assert_eq!(tree.local_bounds(inner).unwrap().width, 80.0);
    assert_eq!(tree.style(reader).unwrap().opacity, 0.4);
    assert!(mount.named_node("wide").is_some());
    assert!(mount.named_node("narrow").is_none());

    mount
        .reload(&replacement, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(
        ["outer", "inner", "reader"].map(|name| mount.named_node(name).unwrap()),
        [outer, inner, reader]
    );
    assert_eq!(tree.style(reader).unwrap().opacity, 0.2);
    let narrow = mount.named_node("narrow").unwrap();
    assert!(mount.named_node("wide").is_none());

    tree.layout(pass());
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(reader).unwrap().opacity, 0.2);
    assert_eq!(mount.named_node("narrow"), Some(narrow));
    assert!(mount.named_node("wide").is_none());
}

#[test]
fn structural_reload_reinstalls_only_its_live_query_scopes() {
    let bundle = app(r#"@fret(1)
extern readonly extra: Bool = "extra"
export component Main() {
    col &host(w: 120px, h: 80px) @container(axis: .inline) {
        frame &leaf(w: 20px, h: 20px) {
            when container.w > 100px { w: 40px }
        }
        if extra { frame(w: 8px, h: 8px) }
    }
}
"#);
    for with_foreign_mount in [false, true] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let extra = store.path("extra");
        assert!(store.set(extra, false.into()));
        let extern_paths = &[extra];
        let options = BundleMountOptions::default().with_extern_paths(extern_paths);
        let foreign = with_foreign_mount.then(|| {
            bundle
                .mount("Main", &mut tree, &mut store, options)
                .unwrap()
        });
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        let host = mount.named_node("host").unwrap();
        let leaf = mount.named_node("leaf").unwrap();
        let viewport = ViewportMetrics::new([240.0, 160.0]);
        tree.layout(LayoutPass::new(viewport));
        assert_eq!(tree.container_query_matches(host), Some(1));
        let foreign = foreign.as_ref().map(|mount| {
            let host = mount.named_node("host").unwrap();
            assert_eq!(tree.container_query_matches(host), Some(1));
            host
        });

        for extra_visible in [true, false] {
            assert!(store.set(extra, extra_visible.into()));
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(mount.named_node("host"), Some(host));
            assert_eq!(mount.named_node("leaf"), Some(leaf));
            tree.layout(LayoutPass::new(viewport).for_root(mount.root(), RootSizing::Surface));
            assert_eq!(tree.container_query_matches(host), Some(1));
            assert_eq!(tree.bounds(leaf).unwrap().width, 40.0);
            if let Some(foreign) = foreign {
                assert_eq!(tree.container_query_matches(foreign), Some(1));
            }
        }
    }
}

#[test]
fn queried_mixed_length_uses_the_target_nodes_calc_table() {
    let bundle = app(r#"@fret(1)
export component Main() {
    col(w: 120px, h: 80px) @container(axis: .inline) {
        frame &leaf(w: 12px, h: 20px) {
            when container.w > 100px { w: 1rem + 4px }
        }
    }
}
"#);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let leaf = mount.named_node("leaf").unwrap();
    let viewport = ViewportMetrics::new([240.0, 160.0]);
    assert_eq!(viewport.root_font_size, 16.0);
    tree.layout(LayoutPass::new(viewport));
    mount.flush(&mut tree, &mut store).unwrap();
    tree.layout(LayoutPass::new(viewport));
    assert_eq!(tree.bounds(leaf).unwrap().width, 20.0);
}

#[test]
fn rem_breakpoint_uses_the_same_default_environment_for_layout_and_paint() {
    let bundle = app(r##"@fret(1)
export component Main() {
    col(w: 120px, h: 80px) @container(axis: .inline) {
        frame &leaf(w: 20px, h: 20px, bg: #000) {
            when container.w > 6rem { w: 40px; bg: #fff }
        }
    }
}
"##);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let leaf = mount.named_node("leaf").unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 160.0])));
    assert_eq!(tree.bounds(leaf).unwrap().width, 40.0);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(leaf).unwrap().background, Color::WHITE);
}

#[test]
fn later_query_wins_per_property_across_different_axis_hosts() {
    let bundle = app(r##"@fret(1)
export component Main() {
    col(w: 120px, h: 80px) @container(axis: .block) {
        col(w: 120px, h: 60px) @container(axis: .inline) {
            frame &leaf(w: 20px, h: 20px) {
                when container.w > 100px { w: 40px; h: 30px; bg: #000 }
                when container.h > 60px { w: 80px; bg: #fff }
            }
        }
    }
}
"##);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let leaf = mount.named_node("leaf").unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 160.0])));
    let bounds = tree.bounds(leaf).unwrap();
    assert_eq!([bounds.width, bounds.height], [80.0, 30.0]);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(leaf).unwrap().background, Color::WHITE);
}

#[test]
fn paint_breakpoint_crossings_only_reproject_subscribers_without_allocating() {
    use fret_core::layout::AxisSizing;

    let bundle = app(r##"@fret(1)
export component LeafQuery() {
    frame &host(w: 80px, h: 80px, bg: #000) @container(axis: .inline) {
        when container.w > 100px { bg: #fff }
    }
}
export component DescendantQuery() {
    col &host(w: 80px, h: 80px) @container(axis: .inline) {
        frame &leaf(w: 20px, h: 20px, bg: #000) {
            when container.w > 100px { bg: #fff }
        }
        frame(w: 20px, h: 20px)
    }
}
"##);
    for entry in ["LeafQuery", "DescendantQuery"] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = bundle
            .mount(entry, &mut tree, &mut store, BundleMountOptions::default())
            .unwrap();
        let host = mount.named_node("host").unwrap();
        let leaf = mount.named_node("leaf");
        if leaf.is_none() {
            // A leaf layout root isolates query evaluation from flex and grid solver scratch.
            tree.detach_subtree(host).unwrap();
        }
        let viewport = ViewportMetrics::new([240.0, 160.0]);
        let mut cross = || {
            let mut allocations = allocation_counter::AllocationInfo::default();
            for (width, color, mask) in [(120.0, Color::WHITE, 1), (80.0, Color::BLACK, 0)] {
                tree.node_mut(host)
                    .unwrap()
                    .edit_style(|style| style.w = Some(AxisSizing::Fixed(Length::Px(width))))
                    .unwrap();
                if leaf.is_some() {
                    tree.layout(LayoutPass::new(viewport));
                }
                allocations += allocation_counter::measure(|| {
                    if leaf.is_none() {
                        tree.layout(LayoutPass::new(viewport));
                    }
                    mount.flush(&mut tree, &mut store).unwrap();
                });
                assert_eq!(mount.last_flush_node_count(), 1);
                assert_eq!(tree.container_query_matches(host), Some(mask));
                assert_eq!(tree.style(leaf.unwrap_or(host)).unwrap().background, color);
            }
            allocations
        };
        cross();
        cross();
        let mut allocations = allocation_counter::AllocationInfo::default();
        for _ in 0..16 {
            allocations += cross();
        }
        assert_eq!(allocations.count_total, 0, "{entry}: {allocations:?}");
        assert_eq!(allocations.bytes_total, 0, "{entry}: {allocations:?}");
    }
}

#[test]
fn query_styles_project_paint_padding_grid_tracks_and_single_pass_sizing() {
    let bundle = app(r##"@fret(1)
export component Main() {
    col(w: 100vw, h: 160px) @container(axis: .both) {
        grid &tiles(w: 80px, h: 60px, cols: [16px], pad_x: 2px, pad_y: 3px, bg: #000, color: #fff) {
            when container.w >= 160px && container.h >= 120px {
                w: 140px
                pad_x: 12px
                cols: [24px, 36px]
                bg: #fff
                color: #000
                radius: 6px
            }
            frame &first(w: 8px, h: 8px, grid_col: 1, grid_row: 1)
            frame &second(w: 8px, h: 8px, grid_col: 2, grid_row: 1)
        }
    }
}
"##);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let grid = mount.named_node("tiles").unwrap();
    let first = mount.named_node("first").unwrap();
    let second = mount.named_node("second").unwrap();
    let wide = ViewportMetrics::new([240.0, 180.0]);
    tree.layout(LayoutPass::new(wide));
    assert_eq!(tree.bounds(grid).unwrap().width, 140.0);
    mount.flush(&mut tree, &mut store).unwrap();
    tree.layout(LayoutPass::new(wide));

    let active = tree.style(grid).unwrap();
    assert_eq!(active.background, Color::WHITE);
    assert_eq!(active.text_color, Color::BLACK);
    assert_eq!(active.corners, Corners::all(6.0));
    assert_eq!(active.padding.start, Length::Px(12.0));
    assert_eq!(active.padding.end, Length::Px(12.0));
    assert_eq!(active.padding.top, Length::Px(3.0));
    assert_eq!(active.grid_template_columns.len(), 2);
    assert_eq!(
        tree.bounds(second).unwrap().x - tree.bounds(first).unwrap().x,
        24.0
    );

    tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 180.0])));
    assert_eq!(tree.bounds(grid).unwrap().width, 80.0);
    mount.flush(&mut tree, &mut store).unwrap();
    let inactive = tree.style(grid).unwrap();
    assert_eq!(inactive.background, Color::BLACK);
    assert_eq!(inactive.text_color, Color::WHITE);
    assert_eq!(inactive.corners, Corners::all(0.0));
    assert_eq!(inactive.padding.start, Length::Px(2.0));
    assert_eq!(inactive.grid_template_columns.len(), 1);
}

#[test]
fn scoped_threshold_tokens_follow_live_theme_changes_with_allocation_free_steady_flush() {
    let bundle = app(r##"@fret(1)
extern readonly roomy: Bool = "roomy"
tokens Responsive { cutoff: Length = 80px }
theme spacious for Responsive { cutoff = 160px }
export component Main() {
    col(w: 120px, h: 100px) @container(axis: .inline) {
        col @theme(apply: roomy ? spacious : Responsive) {
            frame &adaptive(w: 32px, h: 20px, bg: #000) {
                when container.w >= $Responsive.cutoff { w: 72px; bg: #fff }
            }
        }
        frame &plain(w: 32px, h: 20px) {
            when container.w >= $Responsive.cutoff { w: 72px }
        }
    }
}
"##);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let roomy = store.path("roomy");
    assert!(store.set(roomy, UiValue::Bool(false)));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[roomy]),
        )
        .unwrap();
    let adaptive = mount.named_node("adaptive").unwrap();
    let plain = mount.named_node("plain").unwrap();
    let viewport = ViewportMetrics::new([240.0, 180.0]);
    tree.layout(LayoutPass::new(viewport));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.bounds(adaptive).unwrap().width, 72.0);
    assert_eq!(tree.style(adaptive).unwrap().background, Color::WHITE);

    for (roomy_value, width, color) in [(true, 32.0, Color::BLACK), (false, 72.0, Color::WHITE)] {
        assert!(store.set(roomy, UiValue::Bool(roomy_value)));
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(LayoutPass::new(viewport));
        assert_eq!(tree.bounds(adaptive).unwrap().width, width);
        assert_eq!(tree.bounds(plain).unwrap().width, 72.0);
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.style(adaptive).unwrap().background, color);
    }

    let allocations = allocation_counter::measure(|| {
        for _ in 0..16 {
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(mount.last_flush_node_count(), 0);
        }
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    assert_eq!(allocations.bytes_total, 0, "{allocations:?}");
}

#[test]
fn density_and_root_font_scale_refresh_definite_thresholds() {
    let bundle = app(r#"@fret(1)
export component Main() {
    col(w: 120px, h: 100px) @container(axis: .inline) {
        frame &leaf(w: 20px, h: 20px) {
            when container.w > 80dp { w: 40px }
            when container.w > 6rem { h: 40px }
        }
    }
}
"#);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let leaf = mount.named_node("leaf").unwrap();
    let viewport = ViewportMetrics::new([240.0, 180.0]);
    for (density, font_scale, expected) in [
        (1.0, 1.0, [40.0, 40.0]),
        (1.5, 1.0, [20.0, 40.0]),
        (2.0, 2.0, [20.0, 20.0]),
        (1.0, 1.0, [40.0, 40.0]),
    ] {
        let env = SurfaceEnvironment::new(viewport, 96.0, 1.0)
            .with_hud_scale(density)
            .with_font_scale(font_scale);
        mount.set_surface_environment(env);
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(LayoutPass::new(env.viewport));
        let bounds = tree.bounds(leaf).unwrap();
        assert_eq!([bounds.width, bounds.height], expected);
    }
}

#[test]
fn query_layout_aligns_both_axes_and_non_layout_properties_read_container_width() {
    let bundle = app(r##"@fret(1)
export component Main() {
    col(w: 200px, h: 150px) @container(axis: .inline) {
        row &row(w: 120px, h: 50px) {
            when container.w >= 100px { align_x: .end; align_y: .center }
            frame &row_child(size: 10px)
        }
        col &col(w: 120px, h: 50px) {
            when container.w >= 100px { align_x: .end; align_y: .center; pad: 1rem + 2px }
            frame &col_child(size: 10px)
        }
        frame &paint(size: 50px) {
            when container.w >= 100px { bg: #fff; radius: container.w / 20; opacity: 0.75 }
        }
    }
}
"##);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let view = ViewportMetrics::new([200.0, 150.0]);
    tree.layout(LayoutPass::new(view));
    mount.flush(&mut tree, &mut store).unwrap();
    tree.layout(LayoutPass::new(view));

    let bounds = |name| tree.bounds(mount.named_node(name).unwrap()).unwrap();
    let row = bounds("row");
    let row_child = bounds("row_child");
    assert_eq!([row_child.x - row.x, row_child.y - row.y], [110.0, 20.0]);
    let col = bounds("col");
    let col_child = bounds("col_child");
    assert_eq!([col_child.x - col.x, col_child.y - col.y], [92.0, 20.0]);
    let style = tree.style(mount.named_node("paint").unwrap()).unwrap();
    assert_eq!(style.background, Color::WHITE);
    assert_eq!(style.opacity, 0.75);
    assert_eq!(style.corners, Corners::all(10.0));
}
