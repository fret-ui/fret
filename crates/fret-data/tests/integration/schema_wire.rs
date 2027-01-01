use fret_data::schema::{
    BindingMode, EngineRegistryPins, EngineSchemaManifest, OutputDescriptor, OutputOwner,
    OutputUse, OutputVisibility, PropertyDescriptor, PropertyEffect, TagPin, WireValue,
};
use serde::{Serialize, de::DeserializeOwned};

fn assert_wire<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(
    value: T,
    json: &str,
) {
    assert_eq!(serde_json::to_string(&value).unwrap(), json);
    assert_eq!(serde_json::from_str::<T>(json).unwrap(), value);
}

#[test]
fn descriptor_builders_preserve_field_order_renames_and_omissions() {
    let property = PropertyDescriptor::new(
        "value".into(),
        "Bool".into(),
        [BindingMode::Read, BindingMode::Fixed].into(),
        [PropertyEffect::Control].into(),
    )
    .with_nullable(true)
    .with_forward(true)
    .with_port(Some("value".into()))
    .with_default(Some(WireValue::Null));
    assert_eq!(property.default(), Some(&WireValue::Null));
    assert_wire(
        property,
        r#"{"key":"value","type":"Bool","nullable":true,"modes":["fixed","read"],"forward":true,"port":"value","default":null,"effects":["control"]}"#,
    );
    let output = OutputDescriptor::new(
        "visible".into(),
        "root".into(),
        OutputOwner::Controller,
        "Bool".into(),
        OutputVisibility::Public,
        OutputUse::Paint,
    );
    assert_wire(
        output,
        r#"{"key":"visible","source":"root","owner":"controller","type":"Bool","visibility":"public","use":"paint"}"#,
    );
}

#[test]
fn manifest_preserves_pin_order_and_registry_identity() {
    let digest = |n: &str| n.repeat(64);
    let tag = TagPin::new("controls".into(), "slider".into(), 2, digest("a"));
    let pins = EngineRegistryPins::new(
        digest("1"),
        digest("2"),
        digest("3"),
        digest("4"),
        digest("5"),
    );
    let manifest =
        EngineSchemaManifest::new(1, 7, vec![tag], digest("b"), digest("c"), pins.clone());
    assert_eq!(manifest.registry_pins(), pins);
    let json = format!(
        r#"{{"descriptor_schema":1,"engine_contract":7,"tags":[{{"package":"controls","key":"slider","contract":2,"descriptor":"{}"}}],"general_properties":"{}","intrinsics":"{}","codecs":"{}","directives":"{}","effects":"{}","capabilities":"{}","reflection":"{}"}}"#,
        digest("a"),
        digest("b"),
        digest("1"),
        digest("2"),
        digest("3"),
        digest("c"),
        digest("4"),
        digest("5")
    );
    assert_eq!(EngineSchemaManifest::from_json(&json).unwrap(), manifest);
    assert_wire(manifest, &json);
}

#[test]
fn static_contracts_compose_without_runtime_initialization() {
    use fret_core::{PseudoState, semantics::SemanticsRole};
    use fret_data::schema::{
        ControlAttachError, ControlAttachErrorKind, ControlMetadata, ControlPortSpec, PartId,
        PartSpec, PortDomainSpec, PortKind, ProjectionSpec, PropSchema, PropSpec, PropType,
        PropertyCoercion, PropertyCoercionSpec, ResetSpec,
    };
    const PART: PartSpec = PartSpec::new("thumb").with_min_count(1).with_max_count(1);
    const META: ControlMetadata =
        ControlMetadata::new().with_focus_owner(Some(PartId(PART.name())));
    const PROJECTION: ProjectionSpec = ProjectionSpec::new(
        META.focus_owner(),
        SemanticsRole::Button,
        PseudoState::FOCUSED,
        &[],
    )
    .with_state_attrs(&["active"]);
    const PORT: ControlPortSpec = ControlPortSpec::value(PortKind::Number);
    const DOMAIN: PortDomainSpec = PortDomainSpec::new(PORT.name()).with_integer_prop("step");
    const PROP: PropSpec = PropSpec::new(DOMAIN.port(), PropType::Scalar).with_required(true);
    const SCHEMA: PropSchema<'static> = PropSchema::new(PROP.name(), PROP.kind());
    const COERCION: PropertyCoercionSpec =
        PropertyCoercionSpec::new("duration", "duration_ms", PropertyCoercion::DurationToMs);
    const RESET: ResetSpec =
        ResetSpec::new("slider", &["edits"], &[SCHEMA.name(), COERCION.runtime()]);
    const ERROR: ControlAttachError = ControlAttachError::new(
        RESET.id(),
        PART.name(),
        fret_data::SourceSpan {
            file_id: 1,
            start: 2,
            len: 3,
        },
        ControlAttachErrorKind::Missing {
            minimum: PART.min_count(),
            actual: 0,
        },
    );
    assert_eq!(ERROR.part(), PROJECTION.part().unwrap().0);
    assert_eq!(RESET.restore(), &["value", "duration_ms"]);
    assert_eq!(DOMAIN.integer_prop(), Some("step"));
    assert_eq!(PROJECTION.state_attrs(), &["active"]);
}

#[test]
fn descriptor_errors_keep_the_raw_message_separate_from_display() {
    let error =
        fret_data::schema::DescriptorError::new("missing port".into()).with_context("slider");
    assert_eq!(
        error.to_string(),
        "invalid tag descriptor: slider: missing port"
    );
    assert_eq!(error.into_message(), "slider: missing port");
}
