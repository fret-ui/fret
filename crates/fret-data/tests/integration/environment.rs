use fret_core::layout::ViewportMetrics;
use fret_data::SurfaceEnvironment;

#[test]
fn font_scale_replaces_the_previous_multiplier() {
    let env = SurfaceEnvironment::new(ViewportMetrics::new([640.0, 480.0]), 1.25, 2.5);
    let doubled = env.with_font_scale(2.0);
    assert_eq!(
        (doubled.font_scale, doubled.viewport.root_font_size()),
        (2.0, 32.0)
    );
    assert_eq!(doubled.with_font_scale(2.0), doubled);
    let smaller = doubled.with_font_scale(1.5);
    assert_eq!(
        (smaller.font_scale, smaller.viewport.root_font_size()),
        (1.5, 24.0)
    );
    assert_eq!(doubled.with_font_scale(1.0), env);

    let custom = env.with(|env| env.viewport = env.viewport.with_root_font_size(20.0));
    let scaled = custom.with_font_scale(1.5);
    assert_eq!(scaled.viewport.root_font_size(), 30.0);
    assert_eq!(scaled.with_font_scale(2.0).viewport.root_font_size(), 40.0);
}

#[test]
fn font_scale_rejects_invalid_results_and_recovers_from_invalid_prior_scales() {
    let env = SurfaceEnvironment::new(ViewportMetrics::new([640.0, 480.0]), 1.0, 1.0);
    let scaled = env.with_font_scale(1.5);
    for invalid in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert_eq!(scaled.with_font_scale(invalid), scaled);
        let edited = env.with(|env| env.font_scale = invalid);
        assert_eq!(edited.with_font_scale(1.5), scaled);
    }
    assert_eq!(scaled.with_font_scale(f32::MAX), scaled);
    let tiny = env.with(|env| env.viewport = env.viewport.with_root_font_size(f32::MIN_POSITIVE));
    assert_eq!(tiny.with_font_scale(f32::MIN_POSITIVE), tiny);
}

#[test]
fn hud_and_font_scaling_are_independent_of_each_other_and_surface_scaling() {
    let env = SurfaceEnvironment::new(ViewportMetrics::new([640.0, 480.0]), 1.25, 2.5);
    let scaled = env.with_hud_scale(1.75).with_font_scale(1.5);
    assert_eq!(scaled.with_hud_scale(1.75), scaled);
    assert_eq!(env.with_font_scale(1.5).with_hud_scale(1.75), scaled);
    assert_eq!((scaled.dpi, scaled.scale), (1.25, 2.5));
    assert_eq!((scaled.hud_scale, scaled.font_scale), (1.75, 1.5));
    assert_eq!(scaled.viewport.root_font_size(), 24.0);
    assert_eq!(scaled.with_hud_scale(1.0), env.with_font_scale(1.5));
    assert_eq!(scaled.with_font_scale(1.0), env.with_hud_scale(1.75));
}
