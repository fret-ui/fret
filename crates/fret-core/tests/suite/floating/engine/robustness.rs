use fret_core::behaviors::{
    AnchorPlacement, FallbackStrategy, Placement, PlacementAdjustments, PlacementAlign,
    PlacementSide, PlacementStep, PlacementTarget, compute_placement,
};
use fret_render::Rect;

use AnchorPlacement as A;
use PlacementAdjustments as Adjust;
use PlacementSide::{Above, Below, Left, Right};
use PlacementStep::{Arrow, Flip, Hide, Offset};

use super::{VIEWPORT, assert_finite, inside, pipeline, place, point_input, shift, virtual_input};

#[test]
fn legacy_placement_agrees_with_the_pre_refactor_oracle_for_all_adjustments() {
    let cases = [
        (
            Rect::new(-20.0, 70.0, 10.0, 10.0),
            [20.0, 30.0],
            Rect::new(-100.0, 15.0, 100.0, 80.0),
            5.0,
            2.0,
        ),
        (
            Rect::new(-140.0, -23.0, 20.0, 9.0),
            [175.0, 118.0],
            Rect::new(-280.0, -125.0, 151.0, 89.0),
            8.0,
            -1.0,
        ),
        (
            Rect::new(178.0, 115.0, 16.0, 10.0),
            [60.0, 40.0],
            Rect::new(0.0, 0.0, 200.0, 140.0),
            8.0,
            4.0,
        ),
        (
            Rect::new(35.0, 90.0, 0.0, 20.0),
            [19.5, 20.5],
            Rect::new(2.0, 1.0, 50.0, 100.0),
            -2.0,
            3.0,
        ),
        (
            Rect::new(40.0, 80.0, -10.0, 0.0),
            [-45.0, 0.0],
            Rect::new(-25.0, 15.0, -5.0, 0.0),
            8.0,
            -4.0,
        ),
        (
            Rect::new(f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 10.0),
            [f32::INFINITY, f32::NAN],
            Rect::new(-35.0, f32::NAN, f32::INFINITY, 0.0),
            f32::INFINITY,
            f32::NAN,
        ),
    ];
    for (anchor, size, viewport, margin, gap) in cases {
        for bits in 0..64 {
            for side in [Above, Below, Left, Right] {
                for align in [
                    PlacementAlign::Start,
                    PlacementAlign::Center,
                    PlacementAlign::End,
                ] {
                    let rule = Placement::default().with(|placement| {
                        placement.side = side;
                        placement.align = align;
                        placement.gap = gap;
                        placement.margin = margin;
                        placement.adjustments = Adjust::from_bits(bits).unwrap();
                    });
                    assert_eq!(
                        compute_placement(anchor, size, viewport, rule),
                        legacy_oracle(anchor, size, viewport, rule),
                        "{bits:06b} {side:?} {align:?}"
                    );
                }
            }
        }
    }
}

fn legacy_oracle(
    anchor: Rect,
    size: [f32; 2],
    viewport: Rect,
    rule: Placement,
) -> (Rect, PlacementSide) {
    let number = |value: f32| if value.is_finite() { value } else { 0.0 };
    let axes = |rect: Rect| {
        [
            [number(rect.x), number(rect.width).max(0.0)],
            [number(rect.y), number(rect.height).max(0.0)],
        ]
    };
    let area = axes(viewport).map(|[start, span]| {
        let margin = number(rule.margin).clamp(0.0, span * 0.5);
        [start + margin, span - 2.0 * margin]
    });
    let size = std::array::from_fn::<_, 2, _>(|axis| {
        let natural = number(size[axis]).max(0.0);
        if rule.adjustments.bits() & (16 << axis) != 0 {
            natural.min(area[axis][1])
        } else {
            natural
        }
    });
    let main = usize::from(matches!(rule.side, Above | Below));
    let cross = 1 - main;
    let reference = axes(anchor);
    let overflow = |axis: usize, origin: f32| {
        let [start, extent] = area[axis];
        (start - origin).max(0.0) + (origin + size[axis] - start - extent).max(0.0)
    };
    let [start, span] = reference[main];
    let near = start - size[main] - number(rule.gap);
    let far = start + span + number(rule.gap);
    let (preferred, fallback, opposite) = match rule.side {
        Above => (near, far, Below),
        Below => (far, near, Above),
        Left => (near, far, Right),
        Right => (far, near, Left),
    };
    let flips = rule.adjustments.bits();
    let mut origin = [0.0; 2];
    let side = if (flips & (1 << main)) != 0 && overflow(main, fallback) < overflow(main, preferred)
    {
        origin[main] = fallback;
        opposite
    } else {
        origin[main] = preferred;
        rule.side
    };
    let [start, span] = reference[cross];
    let fraction = match rule.align {
        PlacementAlign::Start => 0.0,
        PlacementAlign::Center => 0.5,
        PlacementAlign::End => 1.0,
    };
    let desired = start + (span - size[cross]) * fraction;
    let alternate = start + (span - size[cross]) * (1.0 - fraction);
    origin[cross] =
        if flips & (1 << cross) != 0 && overflow(cross, alternate) < overflow(cross, desired) {
            alternate
        } else {
            desired
        };
    for (axis, origin) in origin.iter_mut().enumerate() {
        let [start, span] = area[axis];
        if flips & (4 << axis) != 0 {
            *origin = origin.clamp(start, start + (span - size[axis]).max(0.0));
        }
    }
    (Rect::new(origin[0], origin[1], size[0], size[1]), side)
}

#[test]
fn seeded_placement_is_translation_invariant_mirrored_and_finds_visible_fallbacks() {
    let mut seed = 0x03e1_dbcd_u32;
    let mut sample = |max| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % max
    };
    let stages = pipeline(&[
        Flip {
            cross_axis: true,
            fallback: FallbackStrategy::BestFit,
        },
        Arrow { padding: 2.0 },
        Hide,
    ]);
    for _ in 0..512 {
        let reference = Rect::new(
            sample(205) as f32 - 5.0,
            sample(165) as f32 - 5.0,
            sample(16) as f32,
            sample(16) as f32,
        );
        let size = [sample(75) as f32 + 1.0, sample(65) as f32 + 1.0];
        let input =
            virtual_input(reference, VIEWPORT, size).with_placement(A::ALL[sample(12) as usize]);
        let settled = place(input, &stages);
        assert_eq!(settled, place(input, &stages));
        let translation = [-300.0, 74.0];
        let translated = place(
            input
                .with_target(PlacementTarget::Rect(reference.translated(translation)))
                .with_viewport(VIEWPORT.translated(translation)),
            &stages,
        );
        assert_eq!(translated.bounds, settled.bounds.translated(translation));
        assert_eq!(
            (translated.side, translated.align, translated.arrow),
            (settled.side, settled.align, settled.arrow)
        );
        assert_eq!(
            (translated.visibility(), translated.overflowed_viewport()),
            (settled.visibility(), settled.overflowed_viewport())
        );

        let mirror =
            |rect: Rect| Rect::new(200.0 - rect.x - rect.width, rect.y, rect.width, rect.height);
        let mirrored = place(
            input
                .with_target(PlacementTarget::Rect(mirror(reference)))
                .with_rtl(true),
            &stages,
        );
        assert_eq!(
            mirrored.bounds,
            mirror(settled.bounds),
            "{reference:?} {:?}",
            input.placement()
        );
        assert_eq!(mirrored.align, settled.align);
        let side = match settled.side {
            Left => Right,
            Right => Left,
            side => side,
        };
        assert_eq!(mirrored.side, side);
        assert_finite(settled);
        assert_finite(mirrored);

        if inside(reference, VIEWPORT) && independently_fits(reference, size) {
            assert!(inside(settled.bounds, VIEWPORT), "{input:?} -> {settled:?}");
            assert!(!settled.overflowed_viewport());
            assert!(!settled.visibility().reference_hidden());
        }
    }

    let view = Rect::new(0.0, 0.0, 20.0, 20.0);
    let mut input =
        virtual_input(Rect::new(10.0, 10.0, 0.0, 0.0), view, [20.0, 20.0]).with_placement(A::End);
    let tie = pipeline(&[Flip {
        cross_axis: false,
        fallback: FallbackStrategy::OppositeOnly,
    }]);
    assert_eq!(place(input, &tie).side, Right);
    let tie = pipeline(&[Flip {
        cross_axis: true,
        fallback: FallbackStrategy::Explicit([A::Top, A::Bottom, A::Start, A::End], 2),
    }]);
    input = input.with_placement(A::EndEnd);
    assert_eq!(place(input, &tie).side, Above);
    let reversed = pipeline(&[Flip {
        cross_axis: true,
        fallback: FallbackStrategy::Explicit([A::Bottom, A::Top, A::Start, A::End], 2),
    }]);
    assert_eq!(place(input, &reversed).side, Below);
}

fn independently_fits(reference: Rect, [width, height]: [f32; 2]) -> bool {
    let [x, y, right, bottom] = [
        reference.x,
        reference.y,
        reference.x + reference.width,
        reference.y + reference.height,
    ];
    [y - height, bottom].into_iter().any(|row| {
        [x, (x + right - width) * 0.5, right - width]
            .into_iter()
            .any(|column| inside(Rect::new(column, row, width, height), VIEWPORT))
    }) || [x - width, right].into_iter().any(|column| {
        [y, (y + bottom - height) * 0.5, bottom - height]
            .into_iter()
            .any(|row| inside(Rect::new(column, row, width, height), VIEWPORT))
    })
}

#[test]
fn extreme_geometry_never_panics_or_publishes_nonfinite_fields() {
    for value in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        -f32::MAX,
        -0.0,
        0.0,
    ] {
        let input = virtual_input(
            Rect::new(value, value, value, value),
            Rect::new(value, value, value, value),
            [value; 2],
        );
        let stages = pipeline(&[
            Offset {
                main: f32::MAX,
                cross: -f32::MAX,
            },
            Flip {
                cross_axis: true,
                fallback: FallbackStrategy::BestFit,
            },
            shift(true, true),
            Arrow { padding: f32::MAX },
            Hide,
        ])
        .try_with_margin(f32::MAX)
        .unwrap();
        assert_finite(place(input, &stages));
        let rule = Placement::default().with(|placement| {
            placement.gap = value;
            placement.margin = value;
        });
        let (legacy, _) = compute_placement(
            Rect::new(value, value, value, value),
            [value; 2],
            input.viewport(),
            rule,
        );
        assert!(
            [legacy.x, legacy.y, legacy.width, legacy.height]
                .into_iter()
                .all(f32::is_finite)
        );
    }
}

#[test]
fn subnormal_arrow_extent_retains_ordered_padding_bounds() {
    let quantum = f32::from_bits(1);
    let input = point_input([0.0, 0.0], VIEWPORT, [3.0 * quantum, 1.0]);
    let placed = place(input, &pipeline(&[Arrow { padding: 1.0 }]));
    assert_finite(placed);
    assert_eq!(placed.arrow.unwrap().offset(), 2.0 * quantum);
}

#[test]
fn subnormal_legacy_viewport_retains_a_nonnegative_inset_span() {
    let quantum = f32::from_bits(1);
    let (placed, side) = compute_placement(
        Rect::new(0.0, 0.0, 0.0, 0.0),
        [1.0, 1.0],
        Rect::new(0.0, 0.0, 2.0, 3.0 * quantum),
        Placement::default().with(|placement| {
            placement.margin = 1.0;
            placement.adjustments = Adjust::empty();
        }),
    );
    assert_eq!(side, Below);
    assert_eq!(placed, Rect::new(0.0, 0.0, 1.0, 1.0));
}
