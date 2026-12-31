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
            "../../../../kits/fret-test/tests/fixtures/FiraMono-subset.ttf"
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
        (", blur: clamp(0px, radius, 8px)", Some(0.0)),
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

#[test]
fn sandbox_proves_blur_bounds_across_length_registers() {
    for property in ["backdrop_blur", "filter_blur"] {
        for (expr, bound) in [
            ("heavy ? 20px : 12px", Some(20)),
            ("clamp(0px, radius, 24px)", Some(24)),
            ("clamp(radius, radius, 24px)", None),
            ("max(2px, min(heavy ? 20px : 3px, 8px)) + 2px", Some(10)),
            ("heavy ? 18dp : 0px", None),
            ("18dp", None),
            ("radius", None),
        ] {
            let bundle = FretBundle::compile_single_module(&format!(
                r#"@fret(1)
extern readonly radius: Length
export component Main(heavy: Bool = false) {{
    frame(w: 20px, h: 20px, {property}: {expr})
}}"#
            ))
            .unwrap();
            let namespace = MountId("mod.blur".into());
            let mut policy = SandboxPolicy::for_mount(namespace.clone());
            policy.allow_read("radius");
            policy.gpu_surface = Some(GpuSurfaceBounds {
                attachment_extent: [100, 100],
                max_scale: 2.0,
                max_samples_per_pixel: NonZeroU32::MIN,
            });
            for limit in [bound.unwrap_or(32) * 2, bound.unwrap_or(32) * 2 - 1] {
                policy.limits.gpu.max_blur_radius = limit;
                let mut store = DataStore::new();
                let paths = [store.path("radius")];
                assert!(store.set(
                    paths[0],
                    fret_data::UiValue::Length(fret_core::layout::Length::Px(1000.0))
                ));
                let options = BundleMountOptions::default()
                    .with_extern_paths(&paths)
                    .with(|options| {
                        options.sandbox = Some(&policy);
                        options.namespace = Some(&namespace);
                    });
                let result = bundle.mount("Main", &mut UiTree::new(), &mut store, options);
                let actual = match result {
                    Ok(_) => None,
                    Err(BundleError::Sandbox(issue)) => Some(issue.kind),
                    Err(e) => panic!("{property} {expr}: {e:?}"),
                };
                let expected = match bound {
                    Some(n) if limit >= 2 * n => None,
                    Some(_) => Some(ValidationKind::GpuLimit(GpuAdmissionResource::BlurRadius)),
                    None => Some(ValidationKind::GpuBoundsUnproved),
                };
                assert_eq!(actual, expected, "{property} {expr} at {limit}");
            }
        }
    }
}

#[test]
fn sandbox_rejects_unbounded_dp_and_limits_dynamic_hud_blur() {
    use fret_data::UiValue;
    let namespace = MountId("mod.zoom".into());
    let mut policy = SandboxPolicy::for_mount(namespace.clone());
    policy.allow_read("zoom");
    policy.gpu_surface = Some(GpuSurfaceBounds {
        attachment_extent: [100, 100],
        max_scale: 1.0,
        max_samples_per_pixel: NonZeroU32::MIN,
    });
    policy.limits.gpu.max_blur_radius = 32;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let zoom = store.path("zoom");
    assert!(store.set(zoom, UiValue::F64(1.0)));
    let paths = [zoom];
    let options = BundleMountOptions::default()
        .with_extern_paths(&paths)
        .with(|options| {
            options.sandbox = Some(&policy);
            options.namespace = Some(&namespace);
        });
    let source = "@fret(1)\nextern readonly zoom: Number\nexport component Main() { col(hud_scale: zoom) { frame &glass(w: 100px, h: 100px, backdrop_blur: 16dp) } }";
    let unbounded = FretBundle::compile_single_module(source).unwrap();
    assert!(
        matches!(unbounded.mount("Main", &mut tree, &mut store, options), Err(BundleError::Sandbox(issue)) if issue.kind == ValidationKind::GpuBoundsUnproved)
    );
    let bounded =
        FretBundle::compile_single_module(&source.replace("16dp", "clamp(0px, 16dp, 32px)"))
            .unwrap();
    let mut mount = bounded
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    for (scale, radius) in [(1.0, 16.0), (1000.0, 32.0)] {
        let _ = store.set(zoom, UiValue::F64(scale));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.style(mount.named_node("glass").unwrap())
                .unwrap()
                .backdrop_blur,
            radius
        );
    }
}

#[test]
fn sandbox_charges_all_reduction_passes_at_the_proved_radius() {
    let namespace = MountId("mod.layers".into());
    let mut policy = SandboxPolicy::for_mount(namespace.clone());
    policy.gpu_surface = Some(GpuSurfaceBounds {
        attachment_extent: [1000, 1000],
        max_scale: 2.0,
        max_samples_per_pixel: NonZeroU32::MIN,
    });
    let bundle = FretBundle::compile_single_module("@fret(1)\nexport component Main(heavy: Bool = false) { frame(backdrop_blur: heavy ? 20px : 12px) }").unwrap();
    // One scene copy, one capture, two ping-pong targets and four reductions.
    for limit in [8, 7] {
        policy.limits.gpu.max_offscreen_megapixels = limit;
        let options = BundleMountOptions::default().with(|o| {
            o.sandbox = Some(&policy);
            o.namespace = Some(&namespace);
        });
        let result = bundle.mount("Main", &mut UiTree::new(), &mut DataStore::new(), options);
        if limit == 8 {
            assert_eq!(
                result.unwrap().gpu_admission_budget().offscreen_samples,
                8_000_000
            );
        } else {
            assert!(
                matches!(result, Err(BundleError::Sandbox(issue)) if issue.kind == ValidationKind::GpuLimit(GpuAdmissionResource::OffscreenSamples))
            );
        }
    }
    let shadow = FretBundle::compile_single_module("@fret(1)\nexport component Main(radius: Length = 1000px) { frame(drop_shadow: {blur: radius, x: 0px}) }").unwrap();
    policy.limits.gpu.max_offscreen_megapixels = 64;
    let options = BundleMountOptions::default().with(|o| {
        o.sandbox = Some(&policy);
        o.namespace = Some(&namespace);
    });
    assert!(
        matches!(shadow.mount("Main", &mut UiTree::new(), &mut DataStore::new(), options), Err(BundleError::Sandbox(issue)) if issue.kind == ValidationKind::GpuBoundsUnproved)
    );
}
