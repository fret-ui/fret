use fret_core::layout::{LayoutPass, ViewportMetrics};
use fret_core::paint::{PaintCache, extract_draw_list};
use fret_core::text::TextLayoutCache;
use fret_core::{DirtyFlags, PseudoState, UiTree};
use fret_data::{DataStore, parse_blueprint, patch::mount_blueprint};
use fret_render::{BlendMode, Color, DrawCmd, DrawList, Isolation};

#[test]
fn compositing_properties_cascade_and_bind_into_the_draw_list() {
    let source = parse_blueprint(
        r#"@fret(1)
extern readonly additive: Bool = "additive"
extern readonly isolated: Bool = "isolated"
tokens Paint { group_opacity: Number = 0.5 }
skin Mixed {
    isolation: .isolate
    blend_mode: .multiply
    opacity: $Paint.group_opacity
    when .hover { isolation: .auto; blend_mode: .src_over }
}
export component Main() {
    row {
        frame &plain(size: 20px, bg: #ffffff)
        frame &styled(size: 20px, bg: #000000, skin: Mixed)
        frame &bound(size: 20px, bg: #ffffff, blend_mode: .screen) {
            when additive { blend_mode: .additive }
            when isolated { blend_mode: .src_over; isolation: .isolate }
        }
    }
}
"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let additive = store.path("additive");
    let isolated = store.path("isolated");
    assert!(store.set(additive, false.into()));
    assert!(store.set(isolated, false.into()));
    let mut mounted = mount_blueprint(&mut tree, &mut store, source, "Main", None).unwrap();
    let root = mounted.root();
    let [plain, styled, bound] =
        ["plain", "styled", "bound"].map(|name| mounted.named_node(name).unwrap());
    let style = tree.style(plain).unwrap();
    assert_eq!(
        (style.isolation, style.blend_mode),
        (Isolation::Auto, BlendMode::SrcOver)
    );
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 60.0])));
    let mut text = TextLayoutCache::new();
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();
    let mut draw = |tree: &UiTree, list: &mut DrawList| {
        extract_draw_list(tree, root, &mut text, &mut cache, 1.0, list);
        assert!(list.is_balanced());
    };
    draw(&tree, &mut list);
    assert!(
        matches!(
            list.commands(),
            [
                DrawCmd::SdfQuad {
                    fill: Color::WHITE,
                    opacity: 1.0,
                    ..
                },
                DrawCmd::PushLayer {
                    blend_mode: BlendMode::Multiply,
                    opacity: 0.5,
                    ..
                },
                DrawCmd::SdfQuad {
                    fill: Color::BLACK,
                    opacity: 1.0,
                    ..
                },
                DrawCmd::PopLayer,
                DrawCmd::PushLayer {
                    blend_mode: BlendMode::Screen,
                    opacity: 1.0,
                    ..
                },
                DrawCmd::SdfQuad {
                    fill: Color::WHITE,
                    opacity: 1.0,
                    ..
                },
                DrawCmd::PopLayer,
            ]
        ),
        "{:?}",
        list.commands()
    );
    let style = tree.style(styled).unwrap();
    assert_eq!(
        (style.isolation, style.blend_mode),
        (Isolation::Isolate, BlendMode::Multiply)
    );

    tree.set_pseudo_state(styled, PseudoState::HOVERED, true);
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.clear_dirty();
    assert!(store.set(additive, true.into()));
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.dirty_flags(bound), DirtyFlags::PAINT);
    draw(&tree, &mut list);
    assert!(
        matches!(
            list.commands(),
            [
                DrawCmd::SdfQuad {
                    fill: Color::WHITE,
                    opacity: 1.0,
                    ..
                },
                DrawCmd::SdfQuad {
                    fill: Color::BLACK,
                    opacity: 0.5,
                    ..
                },
                DrawCmd::PushLayer {
                    blend_mode: BlendMode::Additive,
                    opacity: 1.0,
                    ..
                },
                DrawCmd::SdfQuad {
                    fill: Color::WHITE,
                    opacity: 1.0,
                    ..
                },
                DrawCmd::PopLayer,
            ]
        ),
        "{:?}",
        list.commands()
    );

    assert!(store.set(isolated, true.into()));
    mounted.flush(&mut tree, &mut store).unwrap();
    draw(&tree, &mut list);
    assert!(
        matches!(
            list.commands(),
            [
                DrawCmd::SdfQuad { .. },
                DrawCmd::SdfQuad { .. },
                DrawCmd::PushLayer {
                    blend_mode: BlendMode::SrcOver,
                    opacity: 1.0,
                    ..
                },
                DrawCmd::SdfQuad {
                    fill: Color::WHITE,
                    opacity: 1.0,
                    ..
                },
                DrawCmd::PopLayer,
            ]
        ),
        "{:?}",
        list.commands()
    );
}

#[test]
fn masks_and_filters_project_into_the_same_layer_abi() {
    use fret_render::{ColorMatrix, DropShadow, LayerEffect};

    let source = parse_blueprint(
        r#"@fret(1)
skin Masked {
    mask: .clip
    when .hover { mask: .invert }
}
export component Main() {
    row {
        frame &mask(size: 20px, bg: #ffffff, skin: Masked)
        frame &contrast(size: 20px, bg: #ffffff, mask: .none, blend_mode: .difference)
        frame &filtered(size: 20px, bg: #ffffff, filter_blur: 2px, drop_shadow: { x: -4px, blur: 3px }, filter: "grayscale(1)")
        frame &clear(size: 20px, bg: #ffffff, filter_blur: 0dp, drop_shadow: null)
    }
}
"#,
    ).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mounted = mount_blueprint(&mut tree, &mut store, source, "Main", None).unwrap();
    let expected = LayerEffect::default()
        .with_blur(2.0)
        .with_color_matrix(ColorMatrix::grayscale(1.0))
        .with_drop_shadow(DropShadow::new([-4.0, 0.0], 3.0, Color::BLACK));
    assert_eq!(
        tree.layer_effect(mounted.named_node("filtered").unwrap()),
        Some(expected)
    );
    assert_eq!(
        tree.layer_effect(mounted.named_node("clear").unwrap()),
        None
    );
    tree.layout(LayoutPass::new(ViewportMetrics::new([128.0, 32.0])));
    let mut text = TextLayoutCache::new();
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();
    for (hover, expected_mode) in [(false, BlendMode::DstIn), (true, BlendMode::DstOut)] {
        tree.set_pseudo_state(
            mounted.named_node("mask").unwrap(),
            PseudoState::HOVERED,
            hover,
        );
        mounted.flush(&mut tree, &mut store).unwrap();
        extract_draw_list(&tree, mounted.root(), &mut text, &mut cache, 1.0, &mut list);
        let layers: Vec<_> = list
            .commands()
            .iter()
            .filter_map(|command| match command {
                DrawCmd::PushLayer {
                    blend_mode, effect, ..
                } => Some((
                    *blend_mode,
                    effect.and_then(|id| list.layer_effect(id).copied()),
                )),
                _ => None,
            })
            .collect();
        assert_eq!(
            layers,
            [
                (expected_mode, None),
                (BlendMode::Difference, None),
                (BlendMode::SrcOver, Some(expected))
            ]
        );
    }
}
