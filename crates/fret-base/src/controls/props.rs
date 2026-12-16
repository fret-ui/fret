use std::time::Duration;

use fret_core::{layout::Length, semantics::Orientation};
use fret_data::UiValue;
use fret_render::Color;
use smol_str::SmolStr;

pub(crate) const OPEN: crate::ControlPortSpec = crate::ControlPortSpec {
    phase: fret_data::schema::PortPhase::Presence,
    name: "open",
    default_prop: Some("default-open"),
    request_action: Some("open_change"),
    kind: crate::PortKind::Bool,
};

pub(crate) const fn value_props(port: crate::ControlPortSpec) -> [fret_data::schema::PropSpec; 2] {
    port.value_and_default_properties()
        .expect("port declares a default")
}

/// Reads evaluated controller props using the same conversions across control families.
pub(crate) struct TypedProps<F>(F);

impl<F: Fn(&str) -> UiValue> TypedProps<F> {
    pub(crate) fn new(read: F) -> Self {
        Self(read)
    }

    pub(crate) fn raw(&self, name: &str) -> UiValue {
        (self.0)(name)
    }

    pub(crate) fn bool(&self, name: &str, default: bool) -> bool {
        self.opt_bool(name).unwrap_or(default)
    }

    pub(crate) fn opt_bool(&self, name: &str) -> Option<bool> {
        self.raw(name).as_bool()
    }

    pub(crate) fn i64(&self, name: &str) -> Option<i64> {
        self.raw(name).as_i64()
    }

    pub(crate) fn u64(&self, name: &str) -> Option<u64> {
        match self.raw(name) {
            UiValue::U64(value) => Some(value),
            UiValue::I64(value) => value.try_into().ok(),
            _ => None,
        }
    }

    pub(crate) fn positive(&self, name: &str) -> Option<f64> {
        self.finite_f64(name).filter(|value| *value > 0.0)
    }

    pub(crate) fn finite_f64(&self, name: &str) -> Option<f64> {
        scalar(&self.raw(name))
    }

    pub(crate) fn f64(&self, name: &str, default: f64) -> f64 {
        self.finite_f64(name).unwrap_or(default)
    }

    pub(crate) fn f32(&self, name: &str) -> Option<f32> {
        self.finite_f64(name).and_then(narrow_f32)
    }

    pub(crate) fn duration_ms(&self, name: &str) -> Option<Duration> {
        let millis = self
            .finite_f64(name)
            .filter(|value| !value.is_sign_negative())?;
        Duration::try_from_secs_f64(millis / 1000.0).ok()
    }

    /// Bounds the duration to the supplied maximum and uses the default for invalid input.
    pub(crate) fn clamped_duration_ms(
        &self,
        name: &str,
        default_ms: u64,
        max: Duration,
    ) -> Duration {
        self.duration_ms(name)
            .unwrap_or(Duration::from_millis(default_ms))
            .min(max)
    }

    pub(crate) fn length_px_or_scalar(&self, name: &str) -> Option<f64> {
        length_px_or_scalar(&self.raw(name))
    }

    pub(crate) fn pixels(&self, name: &str) -> Option<f32> {
        self.length_px_or_scalar(name).and_then(narrow_f32)
    }

    pub(crate) fn clamped_pixels(&self, name: &str, default: f64, min: f32) -> f32 {
        self.length_px_or_scalar(name)
            .unwrap_or(default)
            .clamp(f64::from(min), f64::from(f32::MAX)) as f32
    }

    pub(crate) fn nonnegative_pixels(&self, name: &str, default: f32) -> f32 {
        self.length_px_or_scalar(name)
            .filter(|value| !value.is_sign_negative())
            .and_then(narrow_f32)
            .unwrap_or(default)
    }

    pub(crate) fn str<R>(&self, name: &str, parse: impl FnOnce(&str) -> R) -> Option<R> {
        self.raw(name).as_str().map(parse)
    }

    pub(crate) fn smol_str(&self, name: &str) -> Option<SmolStr> {
        self.raw(name).as_str().map(SmolStr::new)
    }

    pub(crate) fn nonempty(&self, name: &str) -> Option<SmolStr> {
        self.smol_str(name).filter(|text| !text.is_empty())
    }

    pub(crate) fn angle(&self, name: &str) -> f32 {
        // Typed angles are radians. Integer literals represent degrees.
        let radians = match self.raw(name) {
            UiValue::I64(degrees) => (degrees.rem_euclid(360) as f64).to_radians(),
            UiValue::U64(degrees) => ((degrees % 360) as f64).to_radians(),
            UiValue::F64(radians) if radians.is_finite() => radians,
            _ => 0.0,
        };
        radians.rem_euclid(std::f64::consts::TAU) as f32
    }

    pub(crate) fn vec2(&self, name: &str) -> Option<[f32; 2]> {
        self.raw(name)
            .as_vec2()
            .filter(|point| point.iter().all(|v| v.is_finite()))
    }

    pub(crate) fn color(&self, name: &str) -> Option<Color> {
        self.raw(name).as_color().filter(|color| {
            [color.r, color.g, color.b, color.a]
                .into_iter()
                .all(f32::is_finite)
        })
    }

    pub(crate) fn orientation(&self, name: &str, default: Orientation) -> Orientation {
        self.str(name, |axis| match axis {
            "vertical" => Orientation::Vertical,
            "horizontal" => Orientation::Horizontal,
            _ => default,
        })
        .unwrap_or(default)
    }

    // The v1 compiler can publish min and max as lengths.
    pub(crate) fn numeric_bounds(&self, lower: f64, upper: f64) -> [f64; 2] {
        let [min, max] = [("minimum", "min"), ("maximum", "max")].map(|(name, fallback)| {
            self.length_px_or_scalar(name)
                .or_else(|| self.length_px_or_scalar(fallback))
        });
        let min = min.unwrap_or(lower);
        [min, max.unwrap_or(upper).max(min)]
    }
}

pub(crate) fn list_or_single(value: &UiValue) -> &[UiValue] {
    value
        .as_list()
        .unwrap_or_else(|| std::slice::from_ref(value))
}

pub(crate) fn scalar(value: &UiValue) -> Option<f64> {
    match *value {
        UiValue::F64(number) => number.is_finite().then_some(number),
        UiValue::U64(_) => value.as_f64(),
        UiValue::I64(integer) => {
            let number = integer as f64;
            // Widen before comparing so a rounded i64::MAX cannot saturate back.
            (number as i128 == i128::from(integer)).then_some(number)
        }
        _ => None,
    }
}

pub(crate) fn length_px_or_scalar(value: &UiValue) -> Option<f64> {
    match *value {
        UiValue::Length(Length::Px(value)) => value.is_finite().then_some(f64::from(value)),
        _ => scalar(value),
    }
}

fn narrow_f32(value: f64) -> Option<f32> {
    let narrowed = value as f32;
    narrowed.is_finite().then_some(narrowed)
}

/// Scales a nonnegative pixel step while keeping its layout representation finite.
pub(crate) fn scaled_pixels(step: f32, count: usize) -> f32 {
    (f64::from(step) * count as f64).min(f64::from(f32::MAX)) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_scalars_require_an_exact_float_round_trip() {
        let boundary = 1_i64 << 53;
        for n in [boundary - 1, boundary, boundary + 2] {
            assert_eq!(scalar(&UiValue::U64(n as u64)), Some(n as f64));
            assert_eq!(scalar(&UiValue::I64(n)), Some(n as f64));
            assert_eq!(scalar(&UiValue::I64(-n)), Some(-n as f64));
        }
        assert_eq!(scalar(&UiValue::I64(i64::MIN)), Some(i64::MIN as f64));
        for value in [
            UiValue::U64((boundary + 1) as u64),
            UiValue::I64(boundary + 1),
            UiValue::I64(-boundary - 1),
            UiValue::I64(i64::MAX),
            UiValue::U64(u64::MAX),
        ] {
            assert_eq!(scalar(&value), None, "{value:?}");
        }
    }

    #[test]
    fn numeric_props_reject_nonfinite_values_and_narrowing_overflow() {
        let props = TypedProps::new(|name: &str| match name {
            "nan" => UiValue::F64(f64::NAN),
            "overflow" => UiValue::F64(f64::MAX),
            "pixel" => UiValue::Length(Length::Px(12.0)),
            "infinite-pixel" => UiValue::Length(Length::Px(f32::INFINITY)),
            "infinite-color" => {
                UiValue::Color(Color::from_linear(0.0, 0.0, f32::NEG_INFINITY, 1.0))
            }
            "integer" => UiValue::I64(20),
            _ => UiValue::Null,
        });
        assert_eq!(props.f64("nan", 1.0), 1.0);
        assert_eq!(props.f32("overflow"), None);
        assert_eq!(props.finite_f64("pixel"), None);
        assert_eq!(props.pixels("pixel"), Some(12.0));
        assert_eq!(props.pixels("infinite-pixel"), None);
        assert_eq!(props.color("infinite-color"), None);
        assert_eq!(
            props.clamped_duration_ms("integer", 40, Duration::from_millis(5)),
            Duration::from_millis(5)
        );
    }

    #[test]
    fn nonnegative_props_check_the_sign_before_conversion() {
        for value in [-f64::from_bits(1), -1e-50, -0.0] {
            let props = TypedProps::new(|_: &str| UiValue::F64(value));
            assert_eq!(props.duration_ms("value"), None, "{value:?}");
            assert_eq!(props.nonnegative_pixels("value", 12.0), 12.0, "{value:?}");
        }
        let props = TypedProps::new(|_: &str| UiValue::F64(0.0));
        assert_eq!(props.duration_ms("value"), Some(Duration::ZERO));
        assert_eq!(props.nonnegative_pixels("value", 12.0).to_bits(), 0);
    }
}
