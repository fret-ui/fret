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

impl BezierCurve {
    /// Build the Studio BezierCurve view in a 300 by 100 SVG view box. The
    /// effective cubic controls match sampling even for linked or auto tangents.
    pub fn studio_view(&self, selected: Option<CurveKeyId>) -> UiValue {
        let domain = self.domain();
        let values = self.values();
        let low = f64::from(*values.start());
        let high = f64::from(*values.end());
        let point = |[x, y]: [f64; 2]| {
            let x = (x - domain.start()) / (domain.end() - domain.start()).max(f64::MIN_POSITIVE);
            let y = (y - low) / (high - low).max(f64::MIN_POSITIVE);
            [x.clamp(0., 1.), y.clamp(-100., 100.)]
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
                let _ = write!(
                    curve,
                    "M{ax:.4} {ay:.4}C{bx:.4} {by:.4} {cx:.4} {cy:.4} {dx:.4} {dy:.4}"
                );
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
        let (side, endpoint) = match side {
            "key" => return self.set_key_positions(&[(index, [key.x(), y])]),
            "in" => (
                TangentSide::In,
                index
                    .checked_sub(1)
                    .and_then(|left| self.segment_at(left))
                    .map(|s| s[2]),
            ),
            "out" => (TangentSide::Out, self.segment_at(index).map(|s| s[1])),
            _ => return false,
        };
        let Some([x, _]) = endpoint else { return false };
        if matches!(key.mode, TangentMode::Auto | TangentMode::Linear) {
            self.set_tangent_mode(key.id, TangentMode::Broken);
        }
        self.drag_tangent(key.id, side, [x - key.x(), y - key.position_f64()[1]])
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
