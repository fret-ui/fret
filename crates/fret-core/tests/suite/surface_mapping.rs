use fret_core::{UiScalePolicy, UiScaleSnap, layout::Edges};
use fret_render::Rect;

#[test]
fn zero_size_and_non_finite_inputs_keep_the_mapping_invertible() {
    for policy in [
        UiScalePolicy::NativeDpi,
        UiScalePolicy::MatchReference {
            reference: [0.0, f32::NAN],
            match_height: f32::NAN,
        },
        UiScalePolicy::ContainAspect {
            reference: [f32::NAN, 0.0],
        },
    ] {
        for attachment in [[0.0; 2], [f32::NAN, 0.0], [0.0, 120.0], [200.0, 120.0]] {
            let mapping = policy.resolve(
                attachment,
                f32::NAN,
                f32::NAN,
                UiScaleSnap::Integer,
                Edges {
                    top: f32::NAN,
                    ..Default::default()
                },
            );
            assert_eq!(mapping.dpi(), 1.0);
            assert!(mapping.scale().is_finite() && mapping.scale() > 0.0);
            let rect = mapping.physical_content_rect();
            assert!(mapping.logical_size().into_iter().all(f32::is_finite));
            assert_eq!(mapping.logical_safe_insets()[2], 0.0);
            let origin = [rect.x, rect.y];
            assert_eq!(mapping.logical_point(origin), [0.0; 2]);
            assert_eq!(mapping.physical_point([0.0; 2]), origin);
            assert_eq!(mapping.hit_point([f32::NAN, rect.y]), None);
            if rect.width == 0.0 || rect.height == 0.0 {
                assert_eq!(mapping.hit_point(origin), None);
            } else {
                assert_eq!(mapping.hit_point(origin), Some([0.0; 2]));
            }
        }
    }
}

#[test]
fn integer_containment_fits_without_changing_dpi_or_safe_inset_units() {
    let mapping = UiScalePolicy::ContainAspect {
        reference: [320.0, 180.0],
    }
    .resolve(
        [800.0, 600.0],
        1.5,
        1.0,
        UiScaleSnap::Integer,
        Edges {
            top: 126.0,
            ..Default::default()
        },
    );
    assert_eq!(mapping.dpi(), 1.5);
    assert_eq!(mapping.scale(), 2.0);
    assert_eq!(
        mapping.physical_content_rect(),
        Rect::new(80.0, 120.0, 640.0, 360.0)
    );
    assert_eq!(mapping.logical_safe_insets()[2], 3.0);
    assert_eq!(mapping.hit_point([720.0, 360.0]), None);
}

#[test]
fn matched_reference_uses_full_attachment_and_blends_axis_ratios() {
    let mapping = UiScalePolicy::MatchReference {
        reference: [400.0, 150.0],
        match_height: 0.5,
    }
    .resolve(
        [800.0, 600.0],
        1.0,
        1.0,
        UiScaleSnap::Continuous,
        Edges::default(),
    );
    assert!((mapping.scale() - 8.0_f32.sqrt()).abs() < 0.00001);
    assert_eq!(
        mapping.physical_content_rect(),
        Rect::new(0.0, 0.0, 800.0, 600.0)
    );
    let [x, y] = mapping.physical_point(mapping.logical_point([400.0, 300.0]));
    assert!((x - 400.0).abs() < 0.0001 && (y - 300.0).abs() < 0.0001);
}
