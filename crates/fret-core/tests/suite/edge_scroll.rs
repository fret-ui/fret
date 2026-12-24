use fret_core::input::{DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED, edge_scroll_velocity};

#[test]
fn velocity_ramps_at_each_edge_and_caps_overlapping_zones() {
    for (position, expected) in [
        (-1.0, -720.0),
        (12.0, -360.0),
        (24.0, 0.0),
        (88.0, 360.0),
        (101.0, 720.0),
    ] {
        assert_eq!(
            edge_scroll_velocity(position, 100.0, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED),
            expected
        );
    }
    assert_eq!(
        edge_scroll_velocity(2.0, 8.0, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED),
        -360.0
    );
    assert_eq!(
        edge_scroll_velocity(4.0, 8.0, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED),
        0.0
    );
}

#[test]
fn velocity_is_zero_for_invalid_input() {
    for index in 0..4 {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut inputs = [0.0, 100.0, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED];
            inputs[index] = value;
            let [position, extent, zone, max_speed] = inputs;
            assert_eq!(edge_scroll_velocity(position, extent, zone, max_speed), 0.0);
        }
    }
    for index in 1..4 {
        for value in [0.0, -1.0] {
            let mut inputs = [0.0, 100.0, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED];
            inputs[index] = value;
            let [position, extent, zone, max_speed] = inputs;
            assert_eq!(edge_scroll_velocity(position, extent, zone, max_speed), 0.0);
        }
    }
}
