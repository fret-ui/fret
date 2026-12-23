use std::sync::Arc;

use fret_core::{
    PseudoState as P, UiTree,
    semantics::{SemanticsNumeric, SemanticsProperties, SemanticsRole as Role},
    text::TextContent,
};
use fret_data::{
    SandboxTags, UiValue,
    schema::{PropSpec, PropType},
};
use smol_str::SmolStr;

use crate::{
    ControlKind, ControlPartSpec, ControlPortSpec, ControlProjector, ControlSpec, ControlState,
    PartCardinality as Count, PartId, PortKind,
    projector::Projection,
    registry::{project, schema_parts, value_ports},
};

use super::props::{TypedProps, scalar, value_props};

const METER_VALUE: ControlPortSpec = ControlPortSpec::value(PortKind::Number);
const METER_FILL: PartId = PartId("fill");
const METER_READING: PartId = PartId("value");
const METER_PARTS: [ControlPartSpec; 2] = [
    ControlPartSpec::new(METER_FILL.0, Count::ZeroOrOne),
    ControlPartSpec::new(METER_READING.0, Count::ZeroOrOne),
];
const METER_OUTPUTS: &[&str] = &[
    "data-state",
    "data-level",
    "data-threshold",
    "data-quality",
    "data-invalid",
    "data-fill",
    "data-readout",
];
pub(crate) const METER: ControlSpec = ControlSpec {
    tag: "meter",
    kind: ControlKind::Meter,
    sandbox_tag: SandboxTags::BOX,
    parts: &METER_PARTS,
    schema_parts: &schema_parts(METER_PARTS),
    ports: &value_ports(METER_VALUE),
    properties: &[
        value_props(METER_VALUE)[0],
        value_props(METER_VALUE)[1],
        PropSpec::new("min", PropType::Scalar),
        PropSpec::new("max", PropType::Scalar),
        PropSpec::new("minimum", PropType::Scalar),
        PropSpec::new("maximum", PropType::Scalar),
        PropSpec::new("low", PropType::Scalar),
        PropSpec::new("high", PropType::Scalar),
        PropSpec::new("optimum", PropType::Scalar),
        PropSpec::new("invalid-reading", PropType::Text),
        PropSpec::new("value-text", PropType::Text),
    ],
    projections: &[
        project(None, Role::Meter, P::INVALID, METER_OUTPUTS),
        project(Some(METER_FILL), Role::Auto, P::INVALID, METER_OUTPUTS),
        project(Some(METER_READING), Role::Text, P::INVALID, METER_OUTPUTS),
    ],
    focus_owner: None,
    active_descendant_target: None,
    keyed_parts: &[],
    visual_outputs: METER_OUTPUTS,
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata::RESETTABLE,
};

#[derive(Debug)]
pub(crate) struct Meter {
    pub(super) min: f64,
    max: f64,
    low: f64,
    high: f64,
    optimum: f64,
    invalid_reading: SmolStr,
    value_text: Option<SmolStr>,
}

impl Default for Meter {
    fn default() -> Self {
        Self::from_props(TypedProps::new(|_: &str| UiValue::Null))
    }
}

impl Meter {
    pub(super) fn from_props(prop: TypedProps<impl Fn(&str) -> UiValue>) -> Self {
        let [min, max] = prop.numeric_bounds(0.0, 1.0);
        let low = prop.f64("low", min).clamp(min, max);
        let high = prop.f64("high", max).clamp(low, max);
        let optimum = prop.f64("optimum", min.midpoint(max)).clamp(min, max);
        Self {
            min,
            max,
            low,
            high,
            optimum,
            invalid_reading: prop
                .smol_str("invalid-reading")
                .unwrap_or_else(|| SmolStr::new_static("Unavailable")),
            value_text: prop.smol_str("value-text"),
        }
    }

    fn reading(&self, accepted: &UiValue) -> (Option<f64>, SmolStr) {
        let Some(value) = scalar(accepted).filter(|_| self.max > self.min) else {
            return (None, self.invalid_reading.clone());
        };
        let value = value.clamp(self.min, self.max);
        let reading = self
            .value_text
            .clone()
            .unwrap_or_else(|| smol_str::format_smolstr!("{value} / {}", self.max));
        (Some(value), reading)
    }

    pub(super) fn project(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        let (accepted, reading) = self.reading(&control.accepted);
        let value = accepted.unwrap_or(self.min);
        let zone = |value| {
            if value < self.low {
                0_i32
            } else if value > self.high {
                2
            } else {
                1
            }
        };
        let valid = accepted.is_some();
        let threshold = match (valid, zone(value)) {
            (false, _) => "invalid",
            (_, 0) => "low",
            (_, 2) => "high",
            _ => "normal",
        };
        let quality = match (valid, (zone(value) - zone(self.optimum)).abs()) {
            (false, _) => "invalid",
            (_, 0) => "optimum",
            (_, 1) => "suboptimal",
            _ => "least-optimal",
        };
        let span = self.max - self.min;
        let fill = if !valid {
            0.0
        } else if span.is_finite() {
            (value - self.min) / span
        } else {
            (value * 0.5 - self.min * 0.5) / (self.max * 0.5 - self.min * 0.5)
        };
        let projection = || {
            let mut next = Projection {
                pseudo: control.projected_state() | if valid { P::empty() } else { P::INVALID },
                state: Some(threshold),
                ..Default::default()
            };
            next.attr(
                "data-level",
                if valid && value == self.optimum {
                    "optimum"
                } else {
                    threshold
                },
            );
            next.attr("data-threshold", threshold);
            next.attr("data-quality", quality);
            next.attr("data-fill", fill.to_string());
            next.attr("data-readout", reading.clone());
            next
        };
        let mut next = projection();
        next.semantics.numeric = valid.then_some(SemanticsNumeric {
            value,
            min: self.min,
            max: self.max,
            step: 0.0,
        });
        let mut properties = SemanticsProperties::default();
        properties.valuetext = if valid {
            tree.authored_semantics(control.root)
                .and_then(|node| node.properties.as_ref()?.valuetext.clone())
                .or_else(|| self.value_text.clone())
        } else {
            None
        }
        .or(Some(reading.clone()));
        next.semantics.properties = Some(Arc::new(properties));
        projector.project(tree, control.spec, control.root, None, next);
        if let Some(node) = control.part(METER_FILL) {
            if let Ok(mut fill_node) = tree.node_mut(node) {
                let _ = fill_node.apply_property("scale-x", &UiValue::F64(fill));
            }
            projector.project(tree, control.spec, node, Some(METER_FILL), projection());
        }
        if let Some(node) = control.part(METER_READING) {
            if !matches!(tree.text_content(node), Some(TextContent::Plain(text)) if text == reading)
                && let Ok(mut reading_node) = tree.node_mut(node)
            {
                let _ = reading_node.set_text(reading.clone());
            }
            projector.project(tree, control.spec, node, Some(METER_READING), projection());
        }
    }
}

#[cfg(test)]
#[test]
fn meter_readings_validate_before_clamping_or_applying_value_text() {
    let mut meter = Meter::default();
    assert_eq!(
        meter.reading(&UiValue::F64(0.5)),
        (Some(0.5), "0.5 / 1".into())
    );
    meter.value_text = Some("Half full".into());
    assert_eq!(
        meter.reading(&UiValue::F64(0.5)),
        (Some(0.5), "Half full".into())
    );
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            meter.reading(&UiValue::F64(value)),
            (None, "Unavailable".into())
        );
    }
}
