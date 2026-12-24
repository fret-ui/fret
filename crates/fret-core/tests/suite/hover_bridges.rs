use fret_render::Rect;

#[test]
fn hover_bridges_widen_toward_the_popup_on_all_four_sides() {
    use fret_core::behaviors::PlacementSide::{Above, Below, Left, Right};

    for (side, anchor, popup, near_anchor, near_popup) in [
        (
            Above,
            Rect::new(10.0, 30.0, 10.0, 10.0),
            Rect::new(40.0, 0.0, 50.0, 20.0),
            [20.0, 27.5],
            [50.0, 22.5],
        ),
        (
            Below,
            Rect::new(10.0, 20.0, 10.0, 10.0),
            Rect::new(40.0, 40.0, 50.0, 20.0),
            [20.0, 32.5],
            [50.0, 37.5],
        ),
        (
            Left,
            Rect::new(30.0, 10.0, 10.0, 10.0),
            Rect::new(0.0, 40.0, 20.0, 50.0),
            [27.5, 20.0],
            [22.5, 50.0],
        ),
        (
            Right,
            Rect::new(20.0, 10.0, 10.0, 10.0),
            Rect::new(40.0, 40.0, 20.0, 50.0),
            [32.5, 20.0],
            [37.5, 50.0],
        ),
    ] {
        assert!(
            fret_core::input::SafeCorridor::rect_poly_contains(anchor, popup, side, near_anchor),
            "{side:?}"
        );
        assert!(
            fret_core::input::SafeCorridor::rect_poly_contains(anchor, popup, side, near_popup),
            "{side:?}"
        );
        let cross = usize::from(matches!(side, Left | Right));
        let mut outside = near_anchor;
        outside[cross] = near_popup[cross];
        assert!(
            !fret_core::input::SafeCorridor::rect_poly_contains(anchor, popup, side, outside),
            "{side:?}"
        );
    }
}
