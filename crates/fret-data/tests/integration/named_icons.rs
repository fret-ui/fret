//! Named vectors share the normal v1 icon projection and paint pipeline.

use fret_data::{DataStore, IconRegistrationError};
use fret_render::Icon;

const BRAND: &[u8] =
    br#"<svg viewBox="0 0 32 32"><path d="M2 2H14V30H2Z"/><path d="M18 2H30V14H18Z"/></svg>"#;
const LINE: &[u8] = br#"<svg fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="square" stroke-linejoin="bevel"><path d="M3 3L12 21L21 3"/></svg>"#;

#[test]
fn registration_validates_before_replacing_and_deduplicates_decoded_geometry() {
    let mut store = DataStore::new();
    let icon = Icon::from_svg_bytes(BRAND).unwrap();
    for name in ["", " ", " a", "a ", "a\0b", "icon://", "icon://a"] {
        assert_eq!(
            store.publish_icon(name, icon.clone()),
            Err(IconRegistrationError::InvalidName)
        );
        assert_eq!(
            store.publish_icon_svg(name, BRAND),
            Err(IconRegistrationError::InvalidName)
        );
        assert!(store.icon(name).is_none());
    }
    let name = "brand/logo";
    let before = store.value_revision();
    assert_eq!(store.publish_icon(name, icon.clone()), Ok(true));
    let published = store.value_revision();
    assert_ne!(before, published);
    assert_eq!(store.publish_icon(name, icon.clone()), Ok(false));
    assert_eq!(store.publish_icon_svg(name, BRAND), Ok(false));
    assert_eq!(published, store.value_revision());
    for invalid in [&b"<svg/>"[..], b"not svg", &[255]] {
        assert_eq!(
            store.publish_icon_svg(name, invalid),
            Err(IconRegistrationError::InvalidSvg)
        );
        assert_eq!(store.icon(name), Some(&icon));
    }
    assert_eq!(
        store.publish_icon(name, icon.mirrored_horizontal()),
        Ok(true)
    );
    assert_eq!(store.publish_icon_svg(name, LINE), Ok(true));
    assert_eq!(store.publish_icon_svg(name, LINE), Ok(false));
    assert!(store.remove_icon(name));
    assert!(store.icon(name).is_none());
    assert!(!store.remove_icon(name));
}

#[cfg(feature = "source")]
mod mounted {
    use super::*;
    use fret_core::{
        NodeId, NodeKind, UiTree,
        layout::{LayoutPass, ViewportMetrics},
        paint::{PaintCache, extract_draw_list},
        text::TextLayoutCache,
    };
    use fret_data::{
        SurfaceEnvironment, UiValue,
        runtime::{BundleMountOptions, FretBundle},
    };
    use fret_render::{Color, DrawList, IconStyle, Rect, StrokeLineCap, StrokeLineJoin};

    fn icon(tree: &UiTree, id: NodeId) -> &Icon {
        let Some(NodeKind::Icon(icon)) = tree.kind(id) else {
            panic!("expected a vector, got {:?}", tree.kind(id))
        };
        icon
    }

    #[test]
    fn direct_and_component_icons_keep_geometry_color_and_hidpi_paint() {
        // Use the registry body without bringing the package's unrelated asset tokens into this module.
        let registry = include_str!("../../../../registries/fret-ui-icons/src/index.fret");
        let component = &registry[registry.find("export component NamedIcon(").unwrap()..];
        let source = [
            r#"@fret(1)
export tokens Icons { default_color: Color = #757575 }
"#,
            component,
            r#"
export component Main() {
    row {
        icon &brand(path: "icon://brand/logo", w: 24dp, h: 24dp, color: #ff0000)
        NamedIcon(name: "brand/logo", size: 24dp, color: #00ff00, key: "copy", mirror_rtl: true)
        NamedIcon(name: "line", size: 24dp, color: #0000ff, key: "line")
    }
}"#,
        ]
        .concat();
        let bundle = FretBundle::compile_single_module(&source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        store.publish_icon_svg("brand/logo", BRAND).unwrap();
        store.publish_icon_svg("line", LINE).unwrap();
        let viewport = ViewportMetrics::new([200., 64.]);
        let options = BundleMountOptions::default()
            .with_environment(SurfaceEnvironment::new(viewport, 2., 2.).with_hud_scale(2.));
        let mount = bundle
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        tree.layout(LayoutPass::new(viewport));
        let brand = mount.named_node("brand").unwrap();
        let copy = tree.find_by_key(mount.root(), "copy").unwrap();
        let line = tree.find_by_key(mount.root(), "line").unwrap();
        assert!(tree.style(copy).unwrap().mirror_rtl);
        for (node, rgb) in [
            (brand, [255, 0, 0]),
            (copy, [0, 255, 0]),
            (line, [0, 0, 255]),
        ] {
            let [r, g, b] = rgb;
            assert_eq!(
                tree.style(node).unwrap().tint,
                Color::from_srgb8(r, g, b, 255)
            );
            assert_eq!(tree.content_bounds(node).unwrap().width, 48.);
        }
        for node in [brand, copy] {
            let vector = icon(&tree, node);
            assert_eq!(vector.view_box(), Rect::new(0., 0., 32., 32.));
            assert_eq!(vector.paths().len(), 2);
            assert!(vector.paths().iter().all(|p| p.style() == IconStyle::Fill));
        }
        let path = &icon(&tree, line).paths()[0];
        assert_eq!(path.style(), IconStyle::Stroke { width: 2. });
        assert_eq!(path.line_cap(), StrokeLineCap::Square);
        assert_eq!(path.line_join(), StrokeLineJoin::Bevel);
        let mut draw = DrawList::new();
        extract_draw_list(
            &tree,
            mount.root(),
            &mut TextLayoutCache::new(),
            &mut PaintCache::new(),
            2.,
            &mut draw,
        );
        assert_eq!(draw.icons().len(), 3);
        assert_eq!(draw.icons()[0].paths(), icon(&tree, brand).paths());
        assert_eq!(draw.icons()[2].paths(), icon(&tree, line).paths());
    }

    #[test]
    fn store_flush_targets_only_readers_and_restores_each_mount_fallback() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
export component Main() {
    row {
        icon &brand(path: "icon://brand/logo")
        icon &other(path: "icon://other")
    }
}"#,
        )
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let fallback = [("brand/logo", Icon::from_svg_bytes(BRAND).unwrap())];
        let options = BundleMountOptions::default().with_named_icons(&fallback);
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        let brand = mount.named_node("brand").unwrap();
        let other = mount.named_node("other").unwrap();
        assert_eq!(icon(&tree, brand), &fallback[0].1);
        assert!(icon(&tree, other).paths().is_empty());
        assert_eq!(store.publish_icon_svg("brand/logo", LINE), Ok(true));
        assert_eq!(store.flush(&mut tree).bindings_patched, 1);
        assert_eq!(icon(&tree, brand), store.icon("brand/logo").unwrap());
        assert_eq!(store.publish_icon_svg("brand/logo", LINE), Ok(false));
        assert_eq!(store.flush(&mut tree).bindings_evaluated, 0);
        assert!(store.remove_icon("brand/logo"));
        assert_eq!(store.flush(&mut tree).bindings_evaluated, 1);
        assert_eq!(icon(&tree, brand), &fallback[0].1);
        store.publish_icon_svg("other", BRAND).unwrap();
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(icon(&tree, other).paths().len(), 2);
        assert!(store.remove_icon("other"));
        assert_eq!(store.flush(&mut tree).bindings_patched, 1);
        assert!(icon(&tree, other).paths().is_empty());
        assert_eq!(mount.named_node("brand"), Some(brand));
        mount.flush(&mut tree, &mut store).unwrap();
        let idle = allocation_counter::measure(|| {
            for _ in 0..32 {
                assert_eq!(store.flush(&mut tree).bindings_evaluated, 0);
                mount.flush(&mut tree, &mut store).unwrap();
            }
        });
        assert_eq!(idle.count_total, 0);
        drop(mount);
        store.publish_icon_svg("other", LINE).unwrap();
        assert_eq!(store.flush(&mut tree).bindings_evaluated, 0);
    }

    #[test]
    fn shared_names_keep_per_tree_work_and_per_path_paint_independent() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
export component Main() {
    row {
        icon &plain(path: "icon://shared")
        icon &edited(path: "icon://shared", stroke_linecap: .butt, stroke_linejoin: .round)
    }
}"#,
        )
        .unwrap();
        let mut store = DataStore::new();
        let mut trees = [UiTree::new(), UiTree::new()];
        let [first, second] = trees.each_mut().map(|tree| {
            bundle
                .mount("Main", tree, &mut store, BundleMountOptions::default())
                .unwrap()
        });
        let [a, b] = &mut trees;
        let plain = first.named_node("plain").unwrap();
        let edited = first.named_node("edited").unwrap();
        let other = second.named_node("plain").unwrap();
        let mixed = br#"<svg><path d="M1 1H9V9Z" fill-rule="evenodd"/><path d="M3 20H21" stroke="currentColor" stroke-width="4" stroke-linecap="square" stroke-linejoin="bevel"/></svg>"#;
        store.publish_icon_svg("shared", LINE).unwrap();
        store.publish_icon_svg("shared", mixed).unwrap();
        assert_eq!(store.flush(a).bindings_evaluated, 2);
        assert!(icon(b, other).paths().is_empty());
        assert_eq!(icon(a, plain), store.icon("shared").unwrap());
        let paths = icon(a, edited).paths();
        assert_eq!(paths[0].style(), IconStyle::EvenOddFill);
        assert_eq!(paths[1].style(), IconStyle::Stroke { width: 4. });
        assert_eq!(paths[1].line_cap(), StrokeLineCap::Butt);
        assert_eq!(paths[1].line_join(), StrokeLineJoin::Round);
        assert_eq!(store.flush(b).bindings_patched, 2);
        assert_eq!(icon(b, other), icon(a, plain));
        assert!(a.remove_subtree(plain));
        store.publish_icon_svg("shared", LINE).unwrap();
        assert_eq!(store.flush(a).bindings_evaluated, 1);
        store.remove_tree(b.id());
        assert_eq!(store.flush(b).bindings_evaluated, 0);
    }

    #[test]
    fn registry_icon_preserves_fills_when_resizing_strokes() {
        use fret_compiler::{CompileOptions, MemoryPackageFs};
        let svg = r#"<svg><path d="M1 1H4V4Z"/><path d="M5 5H15V15H5Z M6 6H9V9H6Z" fill-rule="evenodd"/><path d="M3 20H21" fill="none" stroke="black" stroke-width="4"/></svg>"#;
        let registry = include_str!("../../../../registries/fret-ui-icons/src/index.fret");
        let source = [
            "@fret(1)\nexport tokens Icons { default_color: Color = #757575 }\n",
            &registry[registry.find("export component Icon(").unwrap()..],
            r#"
const mixed: AssetRef<Icon> = "assets/mixed.svg"
export component Main() { Icon(glyph: mixed, size: 24dp, key: "mixed") }"#,
        ]
        .concat();
        let mut fs = MemoryPackageFs::new();
        fs.insert_text("fret.toml", "[package]\nname = 'icons'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[assets]\ninclude = ['assets/*.svg']\n");
        fs.insert_text("src/main.fret", &source);
        fs.insert_text("assets/mixed.svg", svg);
        let bundle =
            FretBundle::compile_package(&fs, "", None, &CompileOptions::default()).unwrap();
        let vectors = [(
            bundle.asset(0).unwrap().digest(),
            Icon::from_svg_bytes(svg.as_bytes()).unwrap(),
        )];
        let mut options = BundleMountOptions::default();
        options.icons = &vectors;
        let mut tree = UiTree::new();
        let mount = bundle
            .mount("Main", &mut tree, &mut DataStore::new(), options)
            .unwrap();
        let paths = icon(&tree, tree.find_by_key(mount.root(), "mixed").unwrap()).paths();
        assert_eq!(paths[0].style(), IconStyle::Fill);
        assert_eq!(paths[1].style(), IconStyle::EvenOddFill);
        assert_eq!(paths[2].style(), IconStyle::Stroke { width: 1.5 });
    }

    #[test]
    fn named_icon_keys_are_checked_before_mount_and_reload() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
export component Main() { icon &target(path: "icon://a") }"#,
        )
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let keys = [
            ("a", Icon::from_svg_bytes(BRAND).unwrap()),
            ("a", Icon::from_svg_bytes(LINE).unwrap()),
        ];
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_named_icons(&keys),
            )
            .unwrap();
        for name in ["", " a", "a ", "a\0b", "icon://a"] {
            let bad = [(name, keys[0].1.clone())];
            let options = BundleMountOptions::default().with_named_icons(&bad);
            assert!(
                bundle
                    .mount("Main", &mut tree, &mut store, options)
                    .is_err()
            );
            assert!(
                mount
                    .reload(&bundle, "Main", &mut tree, &mut store, options)
                    .is_err()
            );
            assert_eq!(icon(&tree, mount.named_node("target").unwrap()), &keys[1].1);
        }
    }

    #[test]
    fn dynamic_paths_cancel_pending_readers_and_clear_on_null() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
extern readonly glyph: String?
export component Main() { icon &target(path: glyph) }"#,
        )
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let path = store.path("glyph");
        assert!(store.set(path, "icon://a".into()));
        store.publish_icon_svg("a", BRAND).unwrap();
        store.publish_icon_svg("b", LINE).unwrap();
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[path]),
            )
            .unwrap();
        let node = mount.named_node("target").unwrap();
        assert_eq!(icon(&tree, node).paths().len(), 2);
        let values: [UiValue; 2] = ["icon://b".into(), "icon://a".into()];
        let mut alternate = || {
            for value in &values {
                assert!(store.set(path, value.clone()));
                mount.flush(&mut tree, &mut store).unwrap();
            }
        };
        for _ in 0..4 {
            alternate();
        }
        let allocations = allocation_counter::measure(|| {
            for _ in 0..64 {
                alternate();
            }
        });
        assert_eq!(allocations.count_total, 0);
        for invalid in [
            "icon://",
            "icon:// a",
            "icon://a ",
            "icon://a\0b",
            "icon://icon://a",
        ] {
            assert!(store.set(path, invalid.into()));
            mount.flush(&mut tree, &mut store).unwrap();
            assert!(icon(&tree, node).paths().is_empty());
        }
        assert!(store.set(path, "icon://a".into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(store.remove_icon("a"));
        for (value, stale, expected) in [
            ("icon://b".into(), "a", Some("M3 3L12 21L21 3")),
            ("icon://missing".into(), "b", None),
            ("M2 2 L22 22".into(), "missing", Some("M2 2 L22 22")),
            (UiValue::Null, "missing", None),
        ] {
            assert!(store.set(path, value));
            mount.flush(&mut tree, &mut store).unwrap();
            store.publish_icon_svg(stale, BRAND).unwrap();
            assert_eq!(store.flush(&mut tree).bindings_evaluated, 0);
            assert_eq!(
                icon(&tree, node).paths().first().map(|p| p.data()),
                expected
            );
            if stale == "b" {
                store.publish_icon_svg("missing", LINE).unwrap();
                assert_eq!(store.flush(&mut tree).bindings_patched, 1);
            }
        }
    }

    #[test]
    fn structural_rebuild_and_reload_keep_named_fallback_and_authored_overrides() {
        let bundle = FretBundle::compile_single_module(r#"@fret(1)
extern readonly show: Bool
export component Main() {
    row {
        if show { icon &target(path: "icon://logo", stroke_width: 3px, stroke_linecap: .butt, view_box: (0.0, 0.0, 48.0, 48.0)) }
    }
}"#).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let paths = [store.path("show")];
        assert!(store.set(paths[0], false.into()));
        let fallback = [("logo", Icon::from_svg_bytes(BRAND).unwrap())];
        let options = BundleMountOptions::default()
            .with_named_icons(&fallback)
            .with_extern_paths(&paths);
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        assert!(store.set(paths[0], true.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        let node = mount.named_node("target").unwrap();
        assert_eq!(icon(&tree, node).paths().len(), 2);
        store.publish_icon_svg("logo", LINE).unwrap();
        assert_eq!(store.flush(&mut tree).bindings_patched, 1);
        assert_eq!(icon(&tree, node).paths()[0].line_cap(), StrokeLineCap::Butt);
        assert_eq!(
            icon(&tree, node).paths()[0].style(),
            IconStyle::Stroke { width: 3. }
        );
        mount
            .reload(&bundle, "Main", &mut tree, &mut store, options)
            .unwrap();
        assert!(store.remove_icon("logo"));
        assert_eq!(store.flush(&mut tree).bindings_evaluated, 1);
        let vector = icon(&tree, mount.named_node("target").unwrap());
        assert_eq!(vector.paths().len(), 2);
        assert_eq!(vector.view_box().width, 48.);
        assert!(
            vector
                .paths()
                .iter()
                .all(|p| p.style() == IconStyle::Stroke { width: 3. })
        );
        assert!(store.set(paths[0], false.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        store.publish_icon_svg("logo", LINE).unwrap();
        assert_eq!(store.flush(&mut tree).bindings_evaluated, 0);
    }
}
