#![cfg(feature = "source")]

use std::num::NonZeroU32;

use fret_core::{
    UiTree,
    layout::{LayoutPass, RootSizing, ViewportMetrics},
    paint::{PaintCache, extract_draw_list},
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, GpuAdmissionResource, GpuSurfaceBounds, MountId, SandboxPolicy, ValidationKind,
    runtime::{BundleError, BundleMountOptions, FretBundle},
};
use fret_render::{DrawCmd, DrawList, GradientColorSpace};

#[test]
fn authored_gradients_share_the_linear_color_space_and_stops() {
    let bundle = FretBundle::compile_single_module(
        r##"@fret(1)
export component Main() {
    text("Gradient", w: 180px, h: 60px, border_width: 4px,
        bg: linear_gradient(0deg, [(#000, 0%), (#fff, 100%)]),
        border_gradient: linear_gradient(0deg, [(#000, 0%), (#fff, 100%)]),
        text_gradient: linear_gradient(0deg, [(#000, 0%), (#fff, 100%)]))
}
"##,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let root = mount.root();
    let mut text = TextLayoutCache::new();
    assert!(
        text.register_font_bytes(include_bytes!(
            "../../../kits/fret-test/tests/fixtures/FiraMono-subset.ttf"
        )) > 0
    );
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([180.0, 60.0]))
            .for_root(root, RootSizing::Surface)
            .with_text(&mut text, 1.0),
    );
    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        root,
        &mut text,
        &mut PaintCache::default(),
        1.0,
        &mut draw,
    );
    let chrome = draw
        .commands()
        .iter()
        .find_map(|command| {
            let DrawCmd::SdfQuad {
                paint: Some(paint), ..
            } = *command
            else {
                return None;
            };
            draw.decoration(draw.quad_paint(paint)?.decoration?)
        })
        .unwrap();
    let glyph = draw
        .commands()
        .iter()
        .find_map(|command| {
            let DrawCmd::GlyphRun {
                gradient: Some(gradient),
                ..
            } = *command
            else {
                return None;
            };
            draw.glyph_gradient(gradient).map(|(paint, _)| paint)
        })
        .unwrap();
    let background = chrome.gradient.unwrap();
    assert_eq!(background.color_space(), GradientColorSpace::Linear);
    assert_eq!(chrome.border_gradient, Some(background));
    assert_eq!(glyph, background);
}

#[test]
fn sandbox_bounds_static_drop_shadow_blur_and_charges_unproven_blur() {
    let namespace = MountId("mod.shadow".into());
    let mut policy = SandboxPolicy::for_mount(namespace.clone());
    policy.gpu_surface = Some(GpuSurfaceBounds {
        attachment_extent: [100, 100],
        max_scale: 1.0,
        max_samples_per_pixel: NonZeroU32::MIN,
    });
    policy.limits.gpu.max_blur_radius = 8;
    let options = BundleMountOptions::default().with(|options| {
        options.sandbox = Some(&policy);
        options.namespace = Some(&namespace);
    });
    for (blur, expected) in [
        ("", Some(0.0)),
        (", blur: 0px", Some(0.0)),
        (", blur: 0dp", Some(0.0)),
        (", blur: 8px", Some(8.0)),
        (", blur: 9px", None),
        (", blur: radius", None),
    ] {
        let bundle = FretBundle::compile_single_module(&format!(
            r##"@fret(1)
export component Main(radius: Length = 0px) {{
    frame &shadow(w: 20px, h: 20px, bg: #fff, drop_shadow: {{ x: 4px{blur} }})
}}
"##
        ))
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let result = bundle.mount("Main", &mut tree, &mut store, options);
        if let Some(expected) = expected {
            let mount = result.unwrap();
            assert_eq!(
                tree.layer_effect(mount.named_node("shadow").unwrap())
                    .unwrap()
                    .drop_shadow
                    .unwrap()
                    .blur,
                expected,
                "{blur:?}",
            );
        } else {
            assert!(matches!(result, Err(BundleError::Sandbox(issue))
                if issue.kind == ValidationKind::GpuLimit(GpuAdmissionResource::BlurRadius)));
        }
    }
}
