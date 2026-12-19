//! On-demand Studio snapshots. Reuse the last value until the model or selection changes.
use crate::{BezierCurve, CurveKeyId, GradientRamp, GradientStopId, TangentMode, TangentSide};
use fret_core::UiValue;
use std::fmt::Write;

fn record<const N: usize>(fields: [(&str, UiValue); N]) -> UiValue {
    UiValue::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect::<std::collections::BTreeMap<_, _>>()
            .into(),
    )
}

fn normalize(value: f64, low: f64, high: f64) -> f64 {
    let span = high - low;
    if span == 0. || !span.is_finite() {
        return 0.;
    }
    (value - low) / span
}

// The convex hull bounds the entire cubic. Keep interior pieces exact and
// flatten exterior pieces onto the sampling limit. Only crossings need splits.
fn append_clamped(path: &mut String, points: [[f64; 2]; 4], depth: u8) {
    let [a, b, c, d] = points;
    let min = points.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
    let max = points
        .iter()
        .map(|p| p[1])
        .fold(f64::NEG_INFINITY, f64::max);
    let svg = |[x, y]: [f64; 2]| [300. * x, 100. * (1. - y.clamp(0., 1.))];
    let [dx, dy] = svg(d);
    if min >= 0. && max <= 1. {
        let [bx, by] = svg(b);
        let [cx, cy] = svg(c);
        let _ = write!(path, "C{bx:.4} {by:.4} {cx:.4} {cy:.4} {dx:.4} {dy:.4}");
    } else if max <= 0. || min >= 1. || max - min < 1e-7 || depth == u8::MAX {
        let _ = write!(path, "L{dx:.4} {dy:.4}");
    } else {
        let midpoint = |p: [f64; 2], q: [f64; 2]| [(p[0] + q[0]) * 0.5, (p[1] + q[1]) * 0.5];
        let ab = midpoint(a, b);
        let bc = midpoint(b, c);
        let cd = midpoint(c, d);
        let left = midpoint(ab, bc);
        let right = midpoint(bc, cd);
        let center = midpoint(left, right);
        append_clamped(path, [a, ab, left, center], depth + 1);
        append_clamped(path, [center, right, cd, d], depth + 1);
    }
}

impl BezierCurve {
    /// Build the Studio BezierCurve view in a 300 by 100 SVG view box. The
    /// effective cubic controls match sampling even for linked or auto tangents.
    pub fn studio_view(&self, selected: Option<CurveKeyId>) -> UiValue {
        let domain = self.domain();
        let values = self.values();
        let low = f64::from(*values.start());
        let high = f64::from(*values.end());
        let point = |[x, y]: [f64; 2]| {
            let x = normalize(x, *domain.start(), *domain.end());
            [x.clamp(0., 1.), normalize(y, low, high)]
        };
        let mut curve = String::new();
        let mut guides = String::new();
        let mut handles = Vec::new();
        let mut active = UiValue::Null;
        for (index, key) in self.keys().iter().enumerate() {
            let [x, y] = point(key.position_f64());
            let chosen = Some(key.id) == selected;
            let handle = |side: u64, x, y| {
                record([
                    ("id", UiValue::U64(key.id.raw())),
                    ("side", UiValue::from(side)),
                    ("x", UiValue::F64(x)),
                    ("y", UiValue::F64(y)),
                    ("active", UiValue::Bool(chosen)),
                ])
            };
            handles.push(handle(0, x, y));
            if chosen {
                active = record([
                    ("id", UiValue::U64(key.id.raw())),
                    ("x", UiValue::F64(key.x())),
                    ("y", UiValue::F64(key.position_f64()[1])),
                    ("linked", UiValue::Bool(key.mode == TangentMode::Linked)),
                ]);
            }
            if let Some(segment) = self.segment_at(index) {
                let [a, b, c, d] = segment.map(point);
                let svg = |[x, y]: [f64; 2]| [300. * x, 100. * (1. - y)];
                let [ax, ay] = svg(a);
                let [bx, by] = svg(b);
                let [cx, cy] = svg(c);
                let [dx, dy] = svg(d);
                let _ = write!(curve, "M{ax:.4} {ay:.4}");
                append_clamped(&mut curve, [a, b, c, d], 0);
                if chosen {
                    let _ = write!(guides, "M{ax:.4} {ay:.4}L{bx:.4} {by:.4}");
                    handles.push(handle(2, b[0], b[1].clamp(0., 1.)));
                }
                if self
                    .keys()
                    .get(index + 1)
                    .is_some_and(|next| Some(next.id) == selected)
                {
                    let _ = write!(guides, "M{dx:.4} {dy:.4}L{cx:.4} {cy:.4}");
                    handles.push(record([
                        ("id", UiValue::U64(self.keys()[index + 1].id.raw())),
                        ("side", UiValue::U64(1)),
                        ("x", UiValue::F64(c[0])),
                        ("y", UiValue::F64(c[1].clamp(0., 1.))),
                        ("active", UiValue::Bool(true)),
                    ]));
                }
            }
        }
        record([
            ("curve", UiValue::from(curve)),
            ("guides", UiValue::from(guides)),
            ("handles", UiValue::List(handles.into())),
            ("active", active),
        ])
    }

    /// Apply the vertical slider's normalized key or tangent request. Manual
    /// editing of a derived tangent starts from the current effective shape.
    pub fn move_handle(&mut self, id: u64, side: &str, fraction: f64) -> bool {
        if !(0.0..=1.0).contains(&fraction) {
            return false;
        }
        let Some((index, &key)) = self
            .keys()
            .iter()
            .enumerate()
            .find(|(_, key)| key.id.raw() == id)
        else {
            return false;
        };
        let values = self.values();
        let y = f64::from(*values.start()) * (1. - fraction) + f64::from(*values.end()) * fraction;
        match side {
            "key" => self.set_key_positions(&[(index, [key.x(), y])]),
            "in" => self.move_vertical(index, TangentSide::In, y),
            "out" => self.move_vertical(index, TangentSide::Out, y),
            _ => false,
        }
    }
}

impl GradientRamp {
    /// Build a bounded color strip from the model's interpolation, independent
    /// of the number of stops. Stop IDs survive crossings and coincident stops.
    pub fn studio_view(&self, selected: Option<GradientStopId>) -> UiValue {
        let mut active = UiValue::Null;
        let stops = self
            .stops()
            .iter()
            .map(|stop| {
                let value = record([
                    ("id", UiValue::U64(stop.id.raw())),
                    ("position", UiValue::F64(f64::from(stop.offset))),
                    ("color", UiValue::Color(stop.color)),
                ]);
                if selected == Some(stop.id) {
                    active = value.clone();
                }
                value
            })
            .collect();
        let samples = (0..128)
            .map(|i| UiValue::Color(self.sample(i as f32 / 127.)))
            .collect();
        record([
            ("samples", UiValue::List(samples)),
            ("stops", UiValue::List(stops)),
            ("active", active),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(curve: &BezierCurve) -> String {
        let UiValue::Object(view) = curve.studio_view(None) else {
            panic!()
        };
        view["curve"].as_str().unwrap().to_owned()
    }

    #[test]
    fn vertical_edits_invert_shared_scale_once() {
        let mut curve = BezierCurve::new(0.0..=1., 0.0..=1.).unwrap();
        let a = curve.add_key([0., 0.]).unwrap();
        let b = curve.add_key([1., 1.]).unwrap();
        for (id, side, dx) in [(a, TangentSide::Out, 1.), (b, TangentSide::In, -1.)] {
            curve.set_tangent_mode(id, TangentMode::Broken);
            assert!(curve.drag_tangent(id, side, [dx, 0.]));
        }
        for _ in 0..8 {
            assert!(curve.move_handle(a.raw(), "out", 0.75));
            assert!(curve.move_handle(b.raw(), "in", 0.25));
            let segment = curve.segment_at(0).unwrap();
            assert_eq!(segment[1], [0.5, 0.75]);
            assert_eq!(segment[2], [0.5, 0.25]);
        }
        curve.set_tangent_mode(a, TangentMode::Linear);
        let before = curve.segment_at(0).unwrap();
        assert!(curve.move_handle(a.raw(), "out", before[1][1]));
        assert_eq!(curve.segment_at(0).unwrap(), before);

        let mut wide = BezierCurve::new_f64(0.0..=1e100, 0.0..=1.).unwrap();
        let start = wide.add_key_f64([0., 0.]).unwrap();
        wide.add_key_f64([1e100, 1.]).unwrap();
        let dx = wide.segment_at(0).unwrap()[1][0];
        assert!(wide.move_handle(start.raw(), "out", 0.5));
        assert_eq!(wide.segment_at(0).unwrap()[1], [dx, 0.5]);
    }

    #[test]
    fn subnormal_domains_span_the_view_and_constant_values_are_flat() {
        for (low, high) in [(0., 1e-310), (-1e-310, 0.)] {
            let mut curve = BezierCurve::new_f64(low..=high, 2.0..=2.).unwrap();
            curve.add_key_f64([low, 2.]).unwrap();
            curve.add_key_f64([high, 2.]).unwrap();
            let svg = path(&curve);
            assert!(svg.starts_with("M0.0000 100.0000"));
            assert!(svg.ends_with("300.0000 100.0000"));
        }
    }

    #[test]
    fn clipped_path_matches_sampling_on_both_sides_of_the_curve() {
        let mut curve = BezierCurve::new(0.0..=1., 0.0..=1.).unwrap();
        let a = curve.add_key([0., 0.5]).unwrap();
        let b = curve.add_key([1., 0.5]).unwrap();
        for (id, side, x, y) in [
            (a, TangentSide::Out, 1. / 3., 3.),
            (b, TangentSide::In, -1. / 3., -3.),
        ] {
            curve.set_tangent_mode(id, TangentMode::Broken);
            assert!(curve.drag_tangent(id, side, [x, y]));
        }
        let svg = path(&curve);
        // Horizontal controls are equally spaced, so t is linear in x on
        // every subdivided span. Check the emitted path after SVG rounding.
        let mut start = [0., 50.];
        for command in svg.split_inclusive(['C', 'L']).skip(1) {
            let values = command
                .trim_end_matches(['C', 'L'])
                .split_whitespace()
                .map(|s| s.parse::<f64>().unwrap())
                .collect::<Vec<_>>();
            let end = [values[values.len() - 2], values[values.len() - 1]];
            for i in 0..=8 {
                let t = f64::from(i) / 8.;
                let u = 1. - t;
                let y = if values.len() == 6 {
                    u * u * u * start[1]
                        + 3. * u * u * t * values[1]
                        + 3. * u * t * t * values[3]
                        + t * t * t * end[1]
                } else {
                    u * start[1] + t * end[1]
                };
                let x = (u * start[0] + t * end[0]) / 300.;
                assert!((1. - y / 100. - f64::from(curve.sample_f64(x))).abs() < 0.000005);
            }
            start = end;
        }
        assert_eq!(start, [300., 50.]);
    }

    #[test]
    fn overshoot_is_flattened_at_the_sample_limit() {
        for (dy, limit, svg_y) in [(400., 1., "0.0000"), (-400., 0., "100.0000")] {
            let mut curve = BezierCurve::new(0.0..=1., 0.0..=1.).unwrap();
            let a = curve.add_key([0., 0.5]).unwrap();
            let b = curve.add_key([1., 0.5]).unwrap();
            for (id, side, x) in [(a, TangentSide::Out, 0.25), (b, TangentSide::In, -0.25)] {
                curve.set_tangent_mode(id, TangentMode::Broken);
                assert!(curve.drag_tangent(id, side, [x, dy]));
            }
            assert_eq!(curve.sample_f64(0.5), limit);
            assert!(path(&curve).contains(&format!("L150.0000 {svg_y}")));
        }
    }
}
